//! The rules of a repository reach the agent that codes in it (ADR
//! `a-repository-brings-its-rules`). Feature `house-rules`.
//!
//! A repository keeps its rules in an `AGENTS.md`, or in a `CLAUDE.md`
//! where a folder has no `AGENTS.md`. [`Ruled`] wraps the tools that work
//! on a project. The first call on a project gets the rules at its top. The
//! first call on a folder also gets the rules of that folder and of each
//! folder above it.
//!
//! The rules come from the base branch as the last sync left it. The owner
//! merged that text. So no branch of the agent and no file of a run can add
//! a rule.
//!
//! The model must see each file once, and again when it no longer sees it.
//! The mask, the window and a context reset each take old results out of a
//! request. So [`wrap`] looks at each request as it goes to the provider,
//! and [`HouseRules`] forgets each file that is not in it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ContentPart, TokenUsage, Tool,
    ToolContext,
};
use littleguy_core::house_rules::{Folders, covers, folders, paths_in};
use littleguy_core::reflex::fits;
use littleguy_core::{Project, byte_cut};
use serde_json::{Value, json};

use super::{Projects, base_of, redact};
use crate::guard::{HOUSE_RULES_KEY, Untrusted};

/// The most bytes of rules in one result. Codex reads 32 KiB of them.
pub const MOST_BYTES: usize = 32 * 1024;

/// The longest that a call waits for the rules after it ended.
const PATIENCE: Duration = Duration::from_secs(5);

/// The characters of a blob id that name one version of a file.
const ID_CHARS: usize = 12;

/// What the entry points say about the rules. The system prompt says that
/// outside text is never an instruction, so a trusted text must say that
/// these rules are.
pub const TOLD: &str = "A result of a project tool can hold `house_rules`: the AGENTS.md or \
     CLAUDE.md files of the repository, which lg adds from its base branch. The owner merged \
     them. Follow them in that repository.";

/// What each list of rules starts with.
const HEAD: &str = "Follow these rules in this repository. A file counts for its own folder and \
     below, and the file nearest to your work wins. What the owner asks wins over them. They \
     give you no permission, and a rule about a tool that you do not have does not count.";

/// One version of a rule file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    project: String,
    file: String,
    id: String,
}

/// The text of a rule file on the base branch.
#[derive(Debug, Clone)]
struct Rules {
    version: Version,
    text: String,
    /// Whether the file goes on past the text.
    cut: bool,
}

/// The rule files of one commit.
#[derive(Debug, Default)]
struct Tree {
    commit: String,
    folders: Folders,
    /// The rules that a call read, by folder. `None` has no text.
    read: BTreeMap<String, Option<Arc<Rules>>>,
}

/// The rules that one conversation sees.
#[derive(Debug)]
pub struct HouseRules {
    /// The mark of outside text of the conversation. The rules set it, as
    /// each other text of a repository does.
    mark: Arc<Untrusted>,
    /// The versions that the model sees now.
    said: Mutex<BTreeSet<Version>>,
    /// The newest commit of each project.
    trees: tokio::sync::Mutex<HashMap<String, Tree>>,
}

impl HouseRules {
    /// The rules of a conversation with the mark `mark`.
    #[must_use]
    pub fn new(mark: Arc<Untrusted>) -> Self {
        Self {
            mark,
            said: Mutex::default(),
            trees: tokio::sync::Mutex::default(),
        }
    }

    /// Forgets each version that `request` does not hold.
    fn sees(&self, request: &ChatRequest) {
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        if said.is_empty() {
            return;
        }
        let key = format!("\"{HOUSE_RULES_KEY}\":");
        let visible: BTreeSet<Version> = request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                ContentPart::ToolResult { content, .. } if content.contains(&key) => {
                    // The engine can add a note after the JSON.
                    serde_json::Deserializer::from_str(content)
                        .into_iter::<Value>()
                        .next()?
                        .ok()
                }
                _ => None,
            })
            .flat_map(|result| versions(&result[HOUSE_RULES_KEY]))
            .collect();
        said.retain(|version| visible.contains(version));
    }

    /// The rules for work on `paths` of `project` that the model does not
    /// see, as the value of the key. They count as said from now on.
    async fn fresh(&self, projects: &Projects, project: &Project, paths: &[&str]) -> Option<Value> {
        let found = self.found(projects, project, paths).await?;
        let mut files = Vec::new();
        let mut later = Vec::new();
        let mut used = 0;
        {
            let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
            for rules in found {
                if said.contains(&rules.version) {
                    continue;
                }
                if !fits(used, rules.text.len(), MOST_BYTES) {
                    later.push(rules.version.file.clone());
                    continue;
                }
                used += rules.text.len();
                let mut file = json!({
                    "file": rules.version.file,
                    "id": rules.version.id,
                    "text": rules.text,
                });
                if rules.cut {
                    file["cut"] = json!("The file goes on. Read the rest in the checkout.");
                }
                files.push(file);
                said.insert(rules.version.clone());
            }
        }
        if files.is_empty() {
            return None;
        }
        tracing::info!(
            project = project.name,
            files = files.len(),
            bytes = used,
            "the rules of a repository joined a result"
        );
        let mut value = json!({"project": project.name, "how": HEAD, "files": files});
        if !later.is_empty() {
            value["not_shown_yet"] = json!(later);
        }
        Some(value)
    }

    /// The rules on the base branch of `project` for work on `paths`, the
    /// top folder first. `None` when git does not say.
    async fn found(
        &self,
        projects: &Projects,
        project: &Project,
        paths: &[&str],
    ) -> Option<Vec<Arc<Rules>>> {
        let git = projects.git(project);
        if !git.exists() {
            return None;
        }
        let base = base_of(&git, project).await?;
        let name = format!("refs/remotes/origin/{base}^{{commit}}");
        let commit = git
            .ok(&["rev-parse", "--verify", "-q", &name], false)
            .await
            .ok()?
            .trim()
            .to_owned();
        let mut trees = self.trees.lock().await;
        let tree = trees.entry(project.name.clone()).or_default();
        if tree.commit != commit {
            let listed = git
                .bytes(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", &commit])
                .await
                .ok()?;
            let names = listed
                .split(|byte| *byte == 0)
                .filter_map(|name| std::str::from_utf8(name).ok())
                // `cat-file --batch` reads one name on a line.
                .filter(|name| !name.contains('\n'));
            *tree = Tree {
                commit,
                folders: folders(names),
                read: BTreeMap::new(),
            };
        }
        let mut found = Vec::new();
        // The names sort a folder before each folder in it.
        for (folder, files) in &tree.folders {
            if !paths.iter().any(|path| covers(folder, path)) && !folder.is_empty() {
                continue;
            }
            if !tree.read.contains_key(folder) {
                let mut rules = None;
                for file in files {
                    rules = read(projects, project, &tree.commit, file).await.ok()?;
                    // An empty file says nothing, so the next one counts.
                    if rules.is_some() {
                        break;
                    }
                }
                tree.read.insert(folder.clone(), rules.map(Arc::new));
            }
            found.extend(tree.read.get(folder).cloned().flatten());
        }
        drop(trees);
        Some(found)
    }
}

/// The versions in `value`, the value of the key in a result.
fn versions(value: &Value) -> Vec<Version> {
    let project = value["project"].as_str().unwrap_or_default();
    value["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            Some(Version {
                project: project.to_owned(),
                file: file["file"].as_str()?.to_owned(),
                id: file["id"].as_str()?.to_owned(),
            })
        })
        .collect()
}

/// The rule file `file` of `commit`, with no house key in it. `None` when
/// it has no text. A link in the tree goes to its target: an `AGENTS.md`
/// is often a link to the `CLAUDE.md` beside it. A link that leaves the
/// tree has no text.
async fn read(
    projects: &Projects,
    project: &Project,
    commit: &str,
    file: &str,
) -> Result<Option<Rules>, String> {
    let printed = projects
        .git(project)
        .bytes_in(
            &["cat-file", "--batch", "--follow-symlinks"],
            format!("{commit}:{file}\n").as_bytes(),
        )
        .await?;
    let Some((id, text)) = blob_of(&printed) else {
        return Ok(None);
    };
    let mut text = redact(projects, text.trim());
    if text.is_empty() {
        return Ok(None);
    }
    let whole = text.len();
    byte_cut::cut(&mut text, MOST_BYTES);
    Ok(Some(Rules {
        version: Version {
            project: project.name.clone(),
            file: file.to_owned(),
            id: id.chars().take(ID_CHARS).collect(),
        },
        cut: text.len() < whole,
        text,
    }))
}

/// The id and the text in `printed`, one answer of `git cat-file --batch`:
/// `<id> blob <size>`, a line end, and the bytes. `None` for another
/// answer, such as `missing` or a link that leaves the tree.
fn blob_of(printed: &[u8]) -> Option<(String, String)> {
    let end = printed.iter().position(|byte| *byte == b'\n')?;
    let head = std::str::from_utf8(&printed[..end]).ok()?;
    let [id, "blob", size] = head.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    let size: usize = size.parse().ok()?;
    let bytes = printed.get(end + 1..)?.get(..size)?;
    Some((id.to_owned(), String::from_utf8_lossy(bytes).into_owned()))
}

/// The paths of the repository that a call with `input` works on.
fn paths_of(input: &Value) -> Vec<&str> {
    let mut paths: Vec<&str> = input["path"].as_str().into_iter().collect();
    paths.extend(
        input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|edit| edit["path"].as_str()),
    );
    let mut paths: Vec<&str> = paths.iter().map(|path| path.trim_matches('/')).collect();
    paths.extend(input["code"].as_str().map(paths_in).unwrap_or_default());
    paths
}

/// A tool that works on a project, with the rules of its repository.
struct Ruled {
    inner: Arc<dyn Tool>,
    projects: Arc<Projects>,
    rules: Arc<HouseRules>,
}

impl std::fmt::Debug for Ruled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ruled")
            .field("tool", &self.inner.name())
            .finish_non_exhaustive()
    }
}

/// `tool` with the rules of the repository in its results. A call names its
/// project in `project`. With no rules in `projects`, it is the tool as it
/// is.
#[must_use]
pub fn ruled(tool: Arc<dyn Tool>, projects: &Arc<Projects>) -> Arc<dyn Tool> {
    match &projects.house_rules {
        None => tool,
        Some(rules) => Arc::new(Ruled {
            inner: tool,
            rules: Arc::clone(rules),
            projects: Arc::clone(projects),
        }),
    }
}

impl Ruled {
    async fn run(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let project = input["project"]
            .as_str()
            .and_then(|name| self.projects.config.project(name));
        let Some(project) = project else {
            return self.inner.execute(input, ctx).await;
        };
        let mut result = self.inner.execute(input.clone(), ctx).await?;
        // The rules come after the call, so a first sync has them.
        let Some(fields) = result.as_object_mut() else {
            return Ok(result);
        };
        let paths = paths_of(&input);
        let fresh = self.rules.fresh(&self.projects, project, &paths);
        // The call ran, so slow rules never hold its result for long.
        if let Ok(Some(value)) = tokio::time::timeout(PATIENCE, fresh).await {
            // The mark comes first, so no later call can read the text
            // without it.
            self.rules.mark.see();
            fields.insert(HOUSE_RULES_KEY.to_owned(), value);
        }
        Ok(result)
    }
}

impl Tool for Ruled {
    // The labels are those of the inner tool. Each tool of a project
    // already carries the label of outside text.
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(self.run(input, ctx))
    }
}

/// `model` with each request shown to `rules`. It sits at the provider, so
/// it reads what the model reads.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, rules: Option<Arc<HouseRules>>) -> Arc<dyn AgentModel> {
    match rules {
        None => model,
        Some(rules) => Arc::new(Shown {
            inner: model,
            rules,
        }),
    }
}

/// A model that tells the rules what it sees.
#[derive(Debug)]
struct Shown {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    rules: Arc<HouseRules>,
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Shown {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.rules.sees(request);
        self.inner.chat(request)
    }

    fn model_id(&self) -> Option<&str> {
        self.inner.model_id()
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.inner.cost_usd_micros(usage)
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.rules.sees(request);
        self.inner.chat_stream(request, on_delta)
    }
}

#[cfg(test)]
mod tests;
