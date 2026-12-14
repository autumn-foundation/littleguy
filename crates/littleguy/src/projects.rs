//! Projects: checkouts that the assistant codes in (ADR
//! `coding-in-a-project`). Feature `projects`.
//!
//! A project is a repository that the git proxy of zerg reaches. The
//! daemon clones and fetches it into `<dir>/<name>`, with its git folder
//! at `<dir>/.git/<name>`, outside the checkout. The model reads and edits
//! the files of the checkout through the daemon, pushes a branch under
//! `lg/<agent>/` and opens a draft PR. No tool merges, marks ready,
//! deletes a branch or pushes another one, and zerg refuses such a push as
//! well.
//!
//! A tick may use a project only when the owner set `ticks = true` on it
//! ([`crate::ticks::ProjectTicks`]). `run_code` in a project waits for the read-write
//! folders of the engine sandbox (autumn-harvest issue #2952).

pub mod files;
pub mod git;

use std::path::PathBuf;
use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, Tool, ToolEffect};
use littleguy_core::config::is_name;
use littleguy_core::{Project, ProjectsConfig};
use littleguy_tools::api::{ApiCall, ProviderApi};
use serde_json::{Value, json};

use self::git::Git;
use crate::patches::edit::{self, Edit};

/// The longest topic of a branch.
pub const MAX_TOPIC: usize = 64;

/// The most characters of a diff that a tool returns.
const MAX_DIFF_CHARS: usize = 60_000;

/// The folder of the checkouts, shared with the daemon. The daemon learns
/// the folder of its config file after it builds the tools, so the tools
/// read the folder at each call.
#[derive(Debug, Clone, Default)]
pub struct Dir(Arc<std::sync::RwLock<PathBuf>>);

impl Dir {
    /// A folder that holds `path`. The daemon starts from the default and
    /// sets it, so only tests build one this way.
    #[cfg(test)]
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self(Arc::new(std::sync::RwLock::new(path)))
    }

    /// Points the folder at `path`.
    pub fn set(&self, path: PathBuf) {
        *self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = path;
    }

    /// The folder.
    #[must_use]
    pub fn get(&self) -> PathBuf {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// What the project tools share.
#[derive(Clone)]
pub struct Projects {
    /// The section of the config.
    pub config: ProjectsConfig,
    /// The folder of the checkouts.
    pub dir: Dir,
    /// The name of the agent in zerg, which names its branches.
    pub agent: String,
    /// The MCP token of the agent.
    token: String,
    /// The San Mateo remote, for the draft PRs.
    pub api: Arc<dyn ProviderApi>,
    /// The values of the house keys. A branch that holds one is refused.
    pub secrets: Arc<Vec<String>>,
}

impl std::fmt::Debug for Projects {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Projects")
            .field("dir", &self.dir)
            .field("agent", &self.agent)
            .finish_non_exhaustive()
    }
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The agent that an MCP token of zerg names: `zmcp.<agent>.<mac>`.
#[must_use]
pub fn agent_of_token(token: &str) -> Option<String> {
    let rest = token.trim().strip_prefix("zmcp.")?;
    let (agent, mac) = rest.split_once('.')?;
    (!mac.is_empty()
        && !agent.is_empty()
        && agent
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    .then(|| agent.to_owned())
}

/// Whether `topic` names a branch topic: parts split by `/`, each a name.
#[must_use]
pub fn is_topic(topic: &str) -> bool {
    (1..=MAX_TOPIC).contains(&topic.len())
        && topic.split('/').all(|part| {
            is_name(part)
                && !std::path::Path::new(part)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
        })
        && !topic.contains("..")
}

impl Projects {
    /// The tools of `config` with the token of the agent. `None` when the
    /// token names no agent.
    #[must_use]
    pub fn new(
        config: ProjectsConfig,
        dir: Dir,
        token: String,
        api: Arc<dyn ProviderApi>,
        secrets: Vec<String>,
    ) -> Option<Self> {
        let agent = agent_of_token(&token)?;
        Some(Self {
            config,
            dir,
            agent,
            token,
            api,
            secrets: Arc::new(secrets),
        })
    }

    /// The project named `name`.
    fn project(&self, name: &str) -> Result<&Project, AgentError> {
        self.config.project(name).ok_or_else(|| {
            let names: Vec<&str> = self
                .config
                .projects
                .iter()
                .map(|p| p.name.as_str())
                .collect();
            refuse(format!(
                "`{name}` is not a project. The projects: {}",
                names.join(", ")
            ))
        })
    }

    /// The git of `project`.
    fn git(&self, project: &Project) -> Git {
        let dir = self.dir.get();
        Git::new(
            dir.join(&project.name),
            dir.join(".git").join(&project.name),
            format!(
                "{}/{}/{}.git",
                self.config.git_url, project.integration, project.repo
            ),
            self.token.clone(),
            &self.agent,
        )
    }

    /// The branch of `topic`.
    fn branch(&self, topic: &str) -> String {
        format!("lg/{}/{topic}", self.agent)
    }

    /// Whether `texts` hold a house key.
    fn holds_secret(&self, texts: &[&str]) -> bool {
        texts
            .iter()
            .any(|text| self.bytes_hold_secret(text.as_bytes()))
    }

    /// Whether `bytes` hold the value of a house key.
    fn bytes_hold_secret(&self, bytes: &[u8]) -> bool {
        self.secrets.iter().any(|secret| {
            let secret = secret.as_bytes();
            !secret.is_empty() && bytes.windows(secret.len()).any(|part| part == secret)
        })
    }
}

/// Whether the staged change from `fork`, or `message`, holds the value of
/// a house key, in a file name or in a file. It reads each staged file
/// whole, as bytes, so no cut or redaction of display output hides a key.
/// A deleted file has no blob.
async fn holds_secret_staged(
    projects: &Projects,
    git: &Git,
    fork: &str,
    message: &str,
) -> Result<bool, AgentError> {
    if projects.holds_secret(&[message]) {
        return Ok(true);
    }
    // The names count too: a key in a file name is in the tree.
    let all = git
        .bytes(&[
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            fork,
        ])
        .await
        .map_err(refuse)?;
    if projects.bytes_hold_secret(&all) {
        return Ok(true);
    }
    let names = git
        .bytes(&[
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            "--diff-filter=d",
            fork,
        ])
        .await
        .map_err(refuse)?;
    for name in names.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name);
        let blob = git
            .bytes(&["cat-file", "blob", &format!(":{name}")])
            .await
            .map_err(refuse)?;
        if projects.bytes_hold_secret(&blob) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The text field `name` of `input`.
fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str, AgentError> {
    input[name]
        .as_str()
        .ok_or_else(|| refuse(format!("`{name}` is a string")))
}

/// The topic of `input`, checked.
fn topic_of(input: &Value) -> Result<Option<&str>, AgentError> {
    match input.get("topic").and_then(Value::as_str) {
        None => Ok(None),
        Some(topic) if is_topic(topic) => Ok(Some(topic)),
        Some(topic) => Err(refuse(format!(
            "`{topic}` is not a topic: parts of letters, digits, `-`, `_` and `.`, split by `/`, \
             {MAX_TOPIC} characters at most"
        ))),
    }
}

/// `text` cut to `max` characters, with a note when it was cut.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}\n[cut at {max} characters]", &text[..at]),
        None => text.to_owned(),
    }
}

/// The state of one project: whether it is checked out, its head, and the
/// files that changed.
async fn state(projects: &Projects, project: &Project) -> Result<Value, AgentError> {
    let git = projects.git(project);
    if !git.exists() {
        return Ok(json!({
            "project": project.name,
            "repo": project.repo,
            "base": project.base,
            "unattended": project.unattended,
            "checked_out": false,
        }));
    }
    let head = git
        .ok(&["rev-parse", "--verify", "-q", "HEAD"], false)
        .await
        .unwrap_or_default();
    let status = git
        .ok(
            &["status", "--porcelain=v1", "--untracked-files=all"],
            false,
        )
        .await
        .map_err(refuse)?;
    let changed: Vec<&str> = status.lines().collect();
    let base_ref = format!("refs/remotes/origin/{}", project.base);
    let ahead = git
        .ok(
            &["rev-list", "--count", &format!("{base_ref}..HEAD")],
            false,
        )
        .await
        .unwrap_or_default();
    let pushed = git
        .ok(
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=3)",
                &format!("refs/remotes/origin/lg/{}/", projects.agent),
            ],
            false,
        )
        .await
        .unwrap_or_default();
    Ok(json!({
        "project": project.name,
        "repo": project.repo,
        "base": project.base,
        "unattended": project.unattended,
        "checked_out": true,
        "head": head.trim(),
        "commits_past_base": ahead.trim().parse::<u64>().unwrap_or(0),
        "changed": changed,
        "branches": pushed.lines().collect::<Vec<_>>(),
    }))
}

/// `project_status`: every project, or one with its diff.
fn project_status(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_status",
        "List the projects you code in, or show one: whether it is checked out, its head, the \
         files you changed and their diff, and the branches you pushed. Name `project` for one.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string", "description": "The project, or leave it out for all."},
            },
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let Some(name) = input.get("project").and_then(Value::as_str) else {
                    let mut all = Vec::new();
                    for project in &projects.config.projects {
                        all.push(state(&projects, project).await?);
                    }
                    return Ok(json!({"projects": all}));
                };
                let project = projects.project(name)?;
                let mut found = state(&projects, project).await?;
                let git = projects.git(project);
                if git.exists() {
                    // `add -N` would change the index, so the diff of new
                    // files waits for the branch.
                    let diff = git.ok(&["diff", "HEAD"], false).await.unwrap_or_default();
                    found["diff"] = json!(cut(&diff, MAX_DIFF_CHARS));
                }
                Ok(found)
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    // The diff and the names quote the repository.
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `project_sync`: clone or fetch a project, and move a clean checkout to
/// its base or to a branch of the agent.
fn project_sync(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_sync",
        "Clone a project, or fetch the newest commits of its base branch, through zerg. A clean \
         checkout then moves to the head of the base. Name `topic` to go on with a branch that \
         you pushed before (`lg/<you>/<topic>`). A checkout with changes keeps them and only \
         fetches, unless you set `discard` to throw them away.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string", "description": "A branch topic that you pushed before."},
                "discard": {"type": "boolean", "description": "Throw away the changes of the checkout."},
            },
            "required": ["project"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let topic = topic_of(&input)?;
                let discard = input["discard"].as_bool().unwrap_or(false);
                sync(&projects, &project, topic, discard).await
            }
        },
    )
    .effect(ToolEffect::Write)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// Clones or fetches `project`, then moves a clean checkout.
async fn sync(
    projects: &Projects,
    project: &Project,
    topic: Option<&str>,
    discard: bool,
) -> Result<Value, AgentError> {
    let git = projects.git(project);
    std::fs::create_dir_all(&git.work_tree).map_err(|e| refuse(e.to_string()))?;
    if !git.exists() {
        if let Some(parent) = git.meta_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| refuse(e.to_string()))?;
        }
        git.ok(&["init", "-q"], false).await.map_err(refuse)?;
    }
    let base_spec = format!("+refs/heads/{0}:refs/remotes/origin/{0}", project.base);
    git.ok(&["fetch", "-q", "--no-tags", &git.url, &base_spec], true)
        .await
        .map_err(refuse)?;
    let mut target = format!("refs/remotes/origin/{}", project.base);
    let mut note = None;
    if let Some(topic) = topic {
        let branch = projects.branch(topic);
        let spec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        match git
            .ok(&["fetch", "-q", "--no-tags", &git.url, &spec], true)
            .await
        {
            Ok(_) => target = format!("refs/remotes/origin/{branch}"),
            Err(_) => {
                note = Some(format!(
                    "{branch} does not exist yet, so the checkout starts at {}",
                    project.base
                ));
            }
        }
    }
    let status = git
        .ok(
            &["status", "--porcelain=v1", "--untracked-files=all"],
            false,
        )
        .await
        .unwrap_or_default();
    let has_head = git
        .ok(&["rev-parse", "--verify", "-q", "HEAD"], false)
        .await
        .is_ok();
    let moved = if status.trim().is_empty() || discard || !has_head {
        git.ok(&["checkout", "-q", "--force", "--detach", &target], false)
            .await
            .map_err(refuse)?;
        git.ok(&["reset", "-q", "--hard", &target], false)
            .await
            .map_err(refuse)?;
        // Ignored files, such as a build cache, stay.
        git.ok(&["clean", "-q", "-f", "-d"], false)
            .await
            .map_err(refuse)?;
        true
    } else {
        false
    };
    let mut found = state(projects, project).await?;
    found["moved_to"] = if moved { json!(target) } else { Value::Null };
    if !moved {
        found["note"] = json!(
            "the checkout has changes, so it stayed where it was. Propose a branch, or sync \
             with `discard`"
        );
    } else if let Some(note) = note {
        found["note"] = json!(note);
    }
    Ok(found)
}

/// `project_read`: a file or a folder of a checkout.
fn project_read(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_read",
        format!(
            "Read a file of a project checkout, or list a folder. `path` is relative to the \
             checkout; leave it empty for the top. A file returns up to {} KiB from `offset`.",
            files::MAX_READ_BYTES / 1024
        ),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "path": {"type": "string"},
                "offset": {"type": "integer", "minimum": 0},
            },
            "required": ["project"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?;
                let git = projects.git(project);
                if !git.exists() {
                    return Err(refuse(format!(
                        "{} is not checked out. Call project_sync first",
                        project.name
                    )));
                }
                let path = input["path"].as_str().unwrap_or_default().trim_matches('/');
                let offset = input["offset"].as_u64().unwrap_or(0);
                match files::read(&git.work_tree, path, offset).map_err(refuse)? {
                    files::Read::File { text, size, more } => {
                        Ok(json!({"path": path, "size": size, "offset": offset, "more": more, "text": text}))
                    }
                    files::Read::Folder { entries, more } => {
                        Ok(json!({"path": path, "entries": entries, "more": more}))
                    }
                }
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// The edits of `input`.
fn edits_of(input: &Value) -> Result<Vec<Edit>, AgentError> {
    serde_json::from_value(input["edits"].clone()).map_err(|e| {
        refuse(format!(
            "`edits` is a list of {{path, old, new}}, {{path, create}} or {{path, delete: true}}: {e}"
        ))
    })
}

/// `project_edit`: exact edits of the files of a checkout.
fn project_edit(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_edit",
        "Change files of a project checkout. Each edit is an exact replacement {path, old, new}, \
         where `old` occurs exactly once in the file, or a new file {path, create}, or {path, \
         delete: true}. The edits apply in order, all or none. No edit writes under .github/ \
         or .git. Returns the diff.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "edits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "old": {"type": "string"},
                            "new": {"type": "string"},
                            "create": {"type": "string"},
                            "delete": {"type": "boolean"},
                        },
                        "required": ["path"],
                    },
                },
            },
            "required": ["project", "edits"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?;
                let git = projects.git(project);
                if !git.exists() {
                    return Err(refuse(format!(
                        "{} is not checked out. Call project_sync first",
                        project.name
                    )));
                }
                let edits = edits_of(&input)?;
                edit::check(&edits).map_err(|e| refuse(e.to_string()))?;
                let base = files::base_files(&git.work_tree, edits.iter().map(Edit::path))
                    .map_err(refuse)?;
                let changes = edit::apply(&base, &edits).map_err(|e| refuse(e.to_string()))?;
                files::write(&git.work_tree, &changes).map_err(refuse)?;
                Ok(json!({
                    "files": changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
                    "diff": cut(&edit::diff(&changes), MAX_DIFF_CHARS),
                }))
            }
        },
    )
    .effect(ToolEffect::Write)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `propose_branch`: commit the checkout and push it to a branch of the
/// agent.
fn propose_branch(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "propose_branch",
        "Commit every change of a project checkout and push it through zerg to your branch \
         `lg/<you>/<topic>`. Push the same topic again to add commits. Nothing merges; open a \
         draft PR with open_pr. A branch never changes .github/, and never holds a secret.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string", "description": "The branch topic, such as `fix-login`."},
                "message": {"type": "string", "description": "The commit message."},
            },
            "required": ["project", "topic", "message"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let topic = topic_of(&input)?.ok_or_else(|| refuse("`topic` is a string"))?;
                let message = text(&input, "message")?.trim().to_owned();
                if message.is_empty() {
                    return Err(refuse("`message` is the commit message"));
                }
                // The topic names the branch on the remote, so it is published.
                if projects.holds_secret(&[topic]) {
                    return Err(refuse("the topic holds the value of a house key"));
                }
                push_branch(&projects, &project, topic, &message).await
            }
        },
    )
    .effect(ToolEffect::External)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// Commits the checkout and pushes it to the branch of `topic`.
async fn push_branch(
    projects: &Projects,
    project: &Project,
    topic: &str,
    message: &str,
) -> Result<Value, AgentError> {
    let git = projects.git(project);
    if !git.exists() {
        return Err(refuse(format!(
            "{} is not checked out. Call project_sync first",
            project.name
        )));
    }
    let base_ref = format!("refs/remotes/origin/{}", project.base);
    git.ok(&["add", "-A"], false).await.map_err(refuse)?;
    let fork = git
        .ok(&["merge-base", "HEAD", &base_ref], false)
        .await
        .map_err(refuse)?;
    let fork = fork.trim();
    // The index against the fork point: the earlier commits and the new
    // changes together.
    let names = git
        .ok(
            &[
                "diff",
                "--cached",
                "--no-renames",
                "--name-only",
                "-z",
                fork,
            ],
            false,
        )
        .await
        .map_err(refuse)?;
    let names: Vec<&str> = names.split('\0').filter(|n| !n.is_empty()).collect();
    if names.is_empty() {
        return Err(refuse(format!(
            "the checkout does not differ from {}, so there is nothing to push",
            project.base
        )));
    }
    if let Some(bad) = names
        .iter()
        .find(|name| !littleguy_core::patch_path::is_patch_path(name))
    {
        git.run(&["reset", "-q"], false).await.ok();
        return Err(refuse(format!(
            "the branch would change `{bad}`. A branch never changes .github/ or .git. Restore it \
             with project_edit, or sync with `discard`"
        )));
    }
    if holds_secret_staged(projects, &git, fork, message).await? {
        git.run(&["reset", "-q"], false).await.ok();
        return Err(refuse(
            "the branch holds the value of a house key. Take it out before you push",
        ));
    }
    let staged = !git
        .run(&["diff", "--cached", "--quiet"], false)
        .await
        .map_err(refuse)?
        .ok;
    if staged {
        git.ok(&["commit", "-q", "--no-verify", "-m", message], false)
            .await
            .map_err(refuse)?;
    }
    let branch = projects.branch(topic);
    let head = git
        .ok(&["rev-parse", "HEAD"], false)
        .await
        .map_err(refuse)?;
    let spec = format!("+HEAD:refs/heads/{branch}");
    git.ok(&["push", "-q", "--no-verify", &git.url, &spec], true)
        .await
        .map_err(refuse)?;
    git.ok(
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            head.trim(),
        ],
        false,
    )
    .await
    .map_err(refuse)?;
    let stat = git
        .ok(&["diff", "--stat", fork, "HEAD"], false)
        .await
        .unwrap_or_default();
    Ok(json!({
        "branch": branch,
        "commit": head.trim(),
        "files": names,
        "stat": cut(&stat, MAX_DIFF_CHARS),
        "next": "open a draft PR with open_pr, or push more commits to the same topic",
    }))
}

/// `open_pr`: a draft PR from a branch of the agent.
fn open_pr(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "open_pr",
        "Open a draft PR from a branch that you pushed with propose_branch into the base branch \
         of the project. The PR is always a draft: the owner reviews, marks it ready and merges. \
         Open one PR per branch.",
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "topic": {"type": "string"},
                "title": {"type": "string", "description": "The PR title, one line."},
                "body": {"type": "string", "description": "Why, what changes, and how you tested it."},
            },
            "required": ["project", "topic", "title", "body"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?.clone();
                let topic = topic_of(&input)?.ok_or_else(|| refuse("`topic` is a string"))?;
                let title = text(&input, "title")?.trim();
                if title.is_empty() || title.contains('\n') {
                    return Err(refuse("`title` is one line of text"));
                }
                let body = text(&input, "body")?;
                if projects.holds_secret(&[topic, title, body]) {
                    return Err(refuse("the PR text holds the value of a house key"));
                }
                draft_pr(&projects, &project, topic, title, body).await
            }
        },
    )
    .effect(ToolEffect::External)
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// Opens the draft PR of `topic`.
async fn draft_pr(
    projects: &Projects,
    project: &Project,
    topic: &str,
    title: &str,
    body: &str,
) -> Result<Value, AgentError> {
    let git = projects.git(project);
    let branch = projects.branch(topic);
    let pushed = git.exists()
        && git
            .ok(
                &[
                    "rev-parse",
                    "--verify",
                    "-q",
                    &format!("refs/remotes/origin/{branch}"),
                ],
                false,
            )
            .await
            .is_ok();
    if !pushed {
        return Err(refuse(format!(
            "{branch} was not pushed. Push it with propose_branch first"
        )));
    }
    let request = json!({
        "title": title,
        "body": body,
        "head": branch,
        "base": project.base,
        "draft": true,
    });
    let answer = projects
        .api
        .send(ApiCall {
            integration: project.integration.clone(),
            method: String::from("POST"),
            path: format!("/repos/{}/pulls", project.repo),
            params: Vec::new(),
            headers: vec![
                (
                    String::from("accept"),
                    String::from("application/vnd.github+json"),
                ),
                (
                    String::from("content-type"),
                    String::from("application/json"),
                ),
            ],
            body: serde_json::to_vec(&request).map_err(|e| refuse(e.to_string()))?,
        })
        .await?;
    let doc: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
    if !(200..300).contains(&answer.status) {
        let why = doc["message"].as_str().map_or_else(
            || {
                String::from_utf8_lossy(&answer.body)
                    .chars()
                    .take(300)
                    .collect()
            },
            str::to_owned,
        );
        return Err(refuse(format!(
            "the draft PR was not opened (status {}): {why}",
            answer.status
        )));
    }
    Ok(json!({
        "number": doc["number"],
        "url": doc["html_url"],
        "branch": branch,
        "draft": true,
    }))
}

/// `project_drop`: remove a checkout and its git folder.
fn project_drop(projects: &Arc<Projects>) -> Arc<dyn Tool> {
    let shared = Arc::clone(projects);
    FnTool::new(
        "project_drop",
        "Remove the checkout of a project from this machine, with its changes that you did not \
         push. The project stays in the config, and project_sync clones it again.",
        json!({
            "type": "object",
            "properties": {"project": {"type": "string"}},
            "required": ["project"],
        }),
        move |input| {
            let projects = Arc::clone(&shared);
            async move {
                let project = projects.project(text(&input, "project")?)?;
                let git = projects.git(project);
                for folder in [&git.work_tree, &git.meta_dir] {
                    match std::fs::remove_dir_all(folder) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(refuse(error.to_string())),
                    }
                }
                Ok(json!({"project": project.name, "dropped": true}))
            }
        },
    )
    .effect(ToolEffect::Write)
    .shared()
}

/// The project tools.
///
/// `[projects] tools = "shell"` leaves out `project_read` and
/// `project_edit`: the model works on the files with `run_code` (ADR
/// `the-harness-fits-the-model`). Git, the branch and the PR tools stay,
/// because they go through the proxy of zerg.
#[must_use]
pub fn tools(projects: &Arc<Projects>) -> Vec<Arc<dyn Tool>> {
    let typed = projects.config.tools == littleguy_core::ProjectTools::Typed;
    let mut out = vec![project_status(projects), project_sync(projects)];
    if typed {
        out.push(project_read(projects));
        out.push(project_edit(projects));
    }
    out.extend([
        propose_branch(projects),
        open_pr(projects),
        project_drop(projects),
    ]);
    out
}

#[cfg(test)]
mod tests;
