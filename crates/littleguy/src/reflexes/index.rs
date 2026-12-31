//! The action of the index reflex: names of code in, what the index of the
//! owner knows about them out.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::{RunId, Tool, ToolContext, ToolEffect};
use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use littleguy_core::reflex::fits;
use serde_json::{Value, json};

use crate::guard::Untrusted;

/// The tool that answers. zerg gives each coding agent the read tools of
/// the index under the server name `index-read` (ADR `the-shared-index`).
pub const TOOL: &str = "index-read__blast_radius";

/// The most names that one call asks about.
const MOST_NAMES: usize = 3;

/// The most bytes of an answer in one result.
pub const MOST_BYTES: usize = 2_000;

/// The most characters about one name.
const MOST_ABOUT: usize = 600;

/// The most rows of one kind for one name.
const MOST_ROWS: usize = 3;

/// The most characters of one text of the index.
const MOST_TEXT: usize = 100;

/// The characters of a commit that name it.
const SHA_CHARS: usize = 12;

/// The names that the reflex remembers, of the newest runs.
const MEMORY: usize = 512;

/// What each answer starts with.
const HEAD: &str = "From the code index of the owner. These are leads as of its last scan, and the \
     files win where they differ. blast_radius and failure_history say more.";

/// A name that a run asked about in a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    run: String,
    repo: String,
    name: String,
}

/// The index of the owner, for the reflex.
pub struct Index {
    tool: Arc<dyn Tool>,
    mark: Arc<Untrusted>,
    asked: Mutex<VecDeque<Asked>>,
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Index")
            .field("tool", &self.tool.name())
            .finish_non_exhaustive()
    }
}

/// What came back about the names of one call.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// The names that the index answered about, known or not.
    pub answered: usize,
    /// The names that it knows.
    pub known: Vec<String>,
    /// The text for the result. Empty when it knows none.
    pub text: String,
}

impl Index {
    /// The index behind one of `tools`, or `None` when no tool reaches it.
    ///
    /// The reflex calls the tool with no policy between. So the tool must
    /// only read.
    #[must_use]
    pub fn of(tools: &[Arc<dyn Tool>], mark: &Arc<Untrusted>) -> Option<Self> {
        tools
            .iter()
            .find(|tool| tool.name() == TOOL && tool.effect() == ToolEffect::ReadOnly)
            .map(|tool| Self {
                tool: Arc::clone(tool),
                mark: Arc::clone(mark),
                asked: Mutex::default(),
            })
    }

    /// Marks that the conversation holds outside text.
    pub fn mark(&self) {
        self.mark.see();
    }

    /// The names of `names` that `run` did not ask about yet, a few at
    /// most. They count as asked from now on.
    #[must_use]
    pub fn fresh(&self, run: &str, repo: &str, names: &[String]) -> Vec<String> {
        let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        let mut fresh = Vec::new();
        for name in names {
            let one = Asked {
                run: run.to_owned(),
                repo: repo.to_owned(),
                name: name.clone(),
            };
            if fresh.len() < MOST_NAMES && !asked.contains(&one) {
                fresh.push(name.clone());
                asked.push_back(one);
            }
        }
        while asked.len() > MEMORY {
            asked.pop_front();
        }
        drop(asked);
        fresh
    }

    /// Lets `run` ask about `name` again: it got no answer.
    pub fn forget(&self, run: &str, repo: &str, name: &str) {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|one| !(one.run == run && one.repo == repo && one.name == name));
    }

    /// Asks about `names` of `repo` for `run`, all at once, and waits
    /// `patience` at most. A name with no answer in time can be asked
    /// about again.
    pub async fn ask(
        &self,
        run: &str,
        repo: &str,
        names: Vec<String>,
        patience: Duration,
    ) -> Reply {
        let mut slots: Vec<Option<Option<String>>> = vec![None; names.len()];
        // The questions stay in this task, so the index gets the trace and
        // the session of the call. The timeout drops each open question.
        let mut questions: FuturesUnordered<_> = names
            .iter()
            .enumerate()
            .map(|(at, name)| async move { (at, about(self.tool.as_ref(), run, repo, name).await) })
            .collect();
        let _ = tokio::time::timeout(patience, async {
            while let Some((at, answer)) = questions.next().await {
                slots[at] = answer;
            }
        })
        .await;
        drop(questions);
        let mut reply = Reply::default();
        for (name, slot) in names.into_iter().zip(slots) {
            match slot {
                None => self.forget(run, repo, &name),
                Some(None) => reply.answered += 1,
                Some(Some(text)) => {
                    reply.answered += 1;
                    if reply.text.is_empty() {
                        reply.text.push_str(HEAD);
                    }
                    if fits(reply.text.len(), text.len() + 1, MOST_BYTES) {
                        reply.text.push('\n');
                        reply.text.push_str(&text);
                        reply.known.push(name);
                    } else {
                        // The run never saw this answer.
                        self.forget(run, repo, &name);
                    }
                }
            }
        }
        reply
    }
}

/// Asks the index about `name`. `None` when no answer came, and
/// `Some(None)` when the index does not know the name.
///
/// The index knows a symbol by its full name, and it answers a bare name
/// with the full names that end in it. So a name with one owner takes two
/// questions. A name with several owners gets the list of them. A path that
/// is no full name asks for its last part, and only an owner that ends in
/// the path counts.
async fn about(tool: &dyn Tool, run: &str, repo: &str, name: &str) -> Option<Option<String>> {
    let mut first = call(tool, run, repo, name).await?;
    let last = name.rsplit("::").next().unwrap_or(name);
    if last != name && !known(&first) {
        answers(&first)?;
        first = call(tool, run, repo, last).await?;
        if known(&first) {
            // The whole name of another symbol is the last part of the path.
            return Some(None);
        }
    }
    if known(&first) {
        return Some(describe(&first));
    }
    answers(&first)?;
    let owners: Vec<&Value> = rows(&first["error"]["suggestions"])
        .filter(|row| ends_with(row["name"].as_str().unwrap_or_default(), name))
        .collect();
    match owners[..] {
        [] => Some(None),
        [one] => {
            let handle = one["record_id"].as_str()?;
            let answer = call(tool, run, repo, handle).await?;
            if known(&answer) {
                return Some(describe(&answer));
            }
            answers(&answer).map(|()| None)
        }
        _ => {
            let total = first["error"]["suggestions_total"]
                .as_u64()
                .and_then(|total| usize::try_from(total).ok())
                .filter(|_| last == name)
                .unwrap_or(owners.len());
            let places = owners.iter().map(|row| {
                format!(
                    "`{}` at {}",
                    short(&row["name"]),
                    short(&row["file_span_handle"])
                )
            });
            let text = format!(
                "- {total} symbols are named `{name}`: {}.",
                listed(places, total)
            );
            Some(Some(text))
        }
    }
}

/// `Some` when an error of the index says that it does not know the name.
/// Any other error, such as a busy store, is no answer, and the run can ask
/// again.
fn answers(error: &Value) -> Option<()> {
    let code = error["error"]["code"].as_str()?;
    matches!(
        code,
        "no_match" | "stale_handle" | "ambiguous_handle" | "unknown_repository_selector"
    )
    .then_some(())
}

/// Whether the full name `full` is `name` or ends in it.
fn ends_with(full: &str, name: &str) -> bool {
    full.strip_suffix(name)
        .is_some_and(|before| before.is_empty() || before.ends_with("::") || before.ends_with('.'))
}

/// One question to the index. `None` when it did not answer.
async fn call(tool: &dyn Tool, run: &str, repo: &str, handle: &str) -> Option<Value> {
    let ctx = ToolContext::new(RunId::new(run), "reflex");
    let input = json!({ "handle": handle, "repo": repo, "depth": 1 });
    match tool.execute(input, &ctx).await.ok()? {
        // An MCP tool gives its answer as a text.
        Value::String(text) => serde_json::from_str(&text).ok(),
        value => Some(value),
    }
}

fn known(answer: &Value) -> bool {
    answer["ok"] == true
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// A text of the index on one line, and not too long.
fn short(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MOST_TEXT)
        .collect()
}

/// `path:line` of a row.
fn place(row: &Value) -> String {
    let path = short(&row["repo_relative_path"]);
    row["span"]["start_line"]
        .as_u64()
        .map_or_else(|| path.clone(), |line| format!("{path}:{line}"))
}

/// The first few of `items`, and how many of `total` the list leaves out.
fn listed(items: impl Iterator<Item = String>, total: usize) -> String {
    let shown: Vec<String> = items.take(MOST_ROWS).collect();
    let mut text = shown.join(", ");
    if total > shown.len() {
        let _ = write!(text, " and {} more", total - shown.len());
    }
    text
}

/// What the answer of `blast_radius` says about its symbol, in a few lines.
fn describe(answer: &Value) -> Option<String> {
    let anchor = rows(&answer["anchors"]).next()?;
    let mut text = format!("- `{}` is at {}.", short(&anchor["name"]), place(anchor));
    let covering: Vec<&Value> = rows(&answer["tests"]["covering"]).collect();
    let is_test = |row: &Value| {
        covering
            .iter()
            .any(|test| test["record_id"] == row["record_id"])
    };
    for (group, says) in [
        ("direct_callers", "Called by"),
        ("construction_sites", "Built by"),
        ("implementation_symbols", "Implementations"),
    ] {
        // The tests have a line of their own.
        let found: Vec<&Value> = rows(&answer["code"][group])
            .filter(|row| !is_test(row))
            .collect();
        if !found.is_empty() {
            let total = found.len();
            let items = found
                .into_iter()
                .map(|row| format!("`{}` ({})", short(&row["name"]), place(row)));
            let _ = write!(text, " {says}: {}.", listed(items, total));
        }
    }
    let count = |name: &str| answer["counts"][name].as_u64().unwrap_or(0);
    let possible = count("possible_callers");
    if possible > 0 {
        let _ = write!(text, " {possible} more may call it, by name only.");
    }
    if !covering.is_empty() {
        let total = usize::try_from(count("tests")).unwrap_or(usize::MAX);
        let items = covering
            .iter()
            .map(|row| format!("`{}`", short(&row["name"])));
        let _ = write!(text, " Tests that reach it: {}.", listed(items, total));
    } else if count("untested_symbols") > 0 {
        text.push_str(" No test reaches it.");
    }
    let failures = count("agent_failures") + count("runtime_failures");
    if failures > 0 {
        let _ = write!(text, " Recorded failures near it: {failures}.");
    }
    // The agent can compare the commit with its own checkout. An older index
    // does not name it.
    if let Some(read) = rows(&answer["freshness"]["repositories"]).next()
        && let Some(sha) = read["head"]["sha"].as_str()
    {
        let sha: String = sha.chars().take(SHA_CHARS).collect();
        let _ = write!(
            text,
            " As of commit {}, read at {}.",
            short(&json!(sha)),
            short(&read["scanned_at"])
        );
    }
    Some(text.chars().take(MOST_ABOUT).collect())
}
