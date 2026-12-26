//! `no_change_needed`: end the work on a subject that needs no change (ADR
//! `no-change-is-a-pass`).
//!
//! The kernel [`littleguy_core::no_change`] reads the call and decides. This
//! module checks each handle of evidence against the git folder of the
//! project, keeps the verdict in the store, and shows the verdicts in
//! `project_status`.
//!
//! The tool is `Internal` and not in the project list of the permission
//! table, so a tick may call it in every project. It writes only the store
//! of the daemon. It carries no label: it reads no outside text. Its
//! summary can still repeat an issue, so each read of the verdicts carries
//! the `untrusted_input` label.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolEffect};
use littleguy_core::Project;
use littleguy_core::no_change::{self, Call, Decision, Handle, MAX_EVIDENCE, MAX_SUMMARY, Reason};
use littleguy_stores::verdicts::{NewVerdict, Verdict};
use serde_json::{Value, json};

use super::git::Git;
use super::{Projects, base_of, refuse, told};

/// The most bytes of a file that a line check reads. A longer file keeps
/// its path checked and its line unchecked.
const MAX_LINE_CHECK_BYTES: u64 = 4 * 1024 * 1024;

/// The most verdicts of a project that `project_status` shows.
pub const STATUS_VERDICTS: u32 = 5;

/// What the description of the tool says. It carries the rule of the tool,
/// as the policy of arXiv 2608.29460 sits beside its tool.
pub const DESCRIPTION: &str = "When the code already does what a subject asks, finish with this tool. It \
     is a success, not a refusal. A subject is an issue, a pull request (such as a CI wake), a \
     board post or an idea. Name the evidence: a commit on the base branch, or a file and line \
     at HEAD, that shows it. An issue or pull number alone is not enough. If any part of the \
     subject still needs a change, list it in `remaining`, and make that change instead: a \
     partial fix is never a no-change verdict. To close an issue after this, call `issues` with \
     `triage`.";

/// Where a handle stands after the git check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The handle.
    pub handle: Handle,
    /// Why it stays unchecked, or `None` when git checked it.
    pub unchecked: Option<String>,
}

impl Checked {
    fn json(&self) -> Value {
        let mut out = serde_json::to_value(&self.handle).unwrap_or(Value::Null);
        if let Some(fields) = out.as_object_mut() {
            fields.insert(String::from("checked"), json!(self.unchecked.is_none()));
            if let Some(why) = &self.unchecked {
                fields.insert(String::from("why"), json!(why));
            }
        }
        out
    }
}

/// Checks `id` against the git folder: a commit that is an ancestor of the
/// base branch of `project`.
async fn check_commit(git: &Git, project: &Project, id: &str) -> Option<String> {
    let spec = format!("{id}^{{commit}}");
    let Ok(full) = git.ok(&["rev-parse", "--verify", "-q", &spec], false).await else {
        return Some(String::from("not a commit of the checkout"));
    };
    let Some(base) = base_of(git, project).await else {
        return Some(String::from("the base branch is not known yet"));
    };
    let base_ref = format!("refs/remotes/origin/{base}");
    match git
        .run(
            &["merge-base", "--is-ancestor", full.trim(), &base_ref],
            false,
        )
        .await
    {
        Ok(output) if output.ok => None,
        Ok(_) => Some(format!("not on the base branch `{base}`")),
        Err(error) => Some(error),
    }
}

/// The number of lines of `bytes`: a last line with no line feed counts.
fn lines_of(bytes: &[u8]) -> u64 {
    let feeds = bytes.split(|b| *b == b'\n').count() - 1;
    let open = usize::from(bytes.last().is_some_and(|b| *b != b'\n'));
    u64::try_from(feeds + open).unwrap_or(u64::MAX)
}

/// Checks `path` and `line` against the tree of HEAD: a file, or a folder
/// when no line is named. A link or a submodule stays unchecked.
async fn check_path(git: &Git, path: &str, line: Option<u64>) -> Option<String> {
    let listed = match git.ok(&["ls-tree", "-z", "HEAD", "--", path], false).await {
        Ok(listed) => listed,
        Err(error) => return Some(error),
    };
    // One entry: `<mode> <type> <id>\t<path>`, ended by a NUL.
    let entry = listed
        .split('\0')
        .find(|entry| entry.split_once('\t').is_some_and(|(_, name)| name == path));
    let Some((meta, _)) = entry.and_then(|entry| entry.split_once('\t')) else {
        return Some(String::from("not in the tree of HEAD"));
    };
    let mut parts = meta.split(' ');
    let (mode, kind, id) = (parts.next(), parts.next(), parts.next());
    match (mode, kind, id) {
        (Some("100644" | "100755"), Some("blob"), Some(id)) => match line {
            None => None,
            Some(line) => check_line(git, id, line).await,
        },
        (Some(_), Some("tree"), _) if line.is_none() => None,
        (Some(_), Some("tree"), _) => Some(String::from("a folder has no lines")),
        (Some("120000"), _, _) => Some(String::from("a link, which the checkout never follows")),
        _ => Some(String::from("not a file of the tree")),
    }
}

/// Checks that the blob `id` has a line `line`.
async fn check_line(git: &Git, id: &str, line: u64) -> Option<String> {
    let size = match git.ok(&["cat-file", "-s", id], false).await {
        Ok(size) => size.trim().parse::<u64>().unwrap_or(u64::MAX),
        Err(error) => return Some(error),
    };
    if size > MAX_LINE_CHECK_BYTES {
        return Some(String::from(
            "the file is too large for a line check; name it with no line",
        ));
    }
    match git.bytes(&["cat-file", "blob", id]).await {
        Ok(bytes) if line <= lines_of(&bytes) => None,
        Ok(bytes) => Some(format!("the file has {} lines", lines_of(&bytes))),
        Err(error) => Some(error),
    }
}

/// Checks each handle of `call` against the git folder of `project`.
pub async fn check(git: &Git, project: &Project, call: &Call) -> Vec<Checked> {
    let mut out = Vec::with_capacity(call.evidence.len());
    for handle in &call.evidence {
        let unchecked = match handle {
            Handle::Commit(id) => check_commit(git, project, id).await,
            Handle::Path { path, line } => check_path(git, path, *line).await,
            Handle::Issue(_) | Handle::Pull(_) => Some(String::from(
                "the daemon cannot check an issue or pull number",
            )),
        };
        out.push(Checked {
            handle: handle.clone(),
            unchecked,
        });
    }
    out
}

/// Runs one call: parse, check, decide, keep.
async fn conclude(projects: &Projects, input: &Value, run_id: &str) -> Result<Value, AgentError> {
    let call = no_change::parse(input).map_err(refuse)?;
    let project = projects.project(&call.project)?.clone();
    let handles = call.evidence.len();
    // A remaining part or a wrong count needs no git.
    if let Some(refusal) = no_change::decide(call.remaining.len(), handles, handles).refusal() {
        return Err(refuse(refusal));
    }
    if projects.holds_secret(&[&call.summary]) {
        return Err(refuse("the summary holds the value of a house key"));
    }
    let Some(stores) = projects.verdicts.as_ref() else {
        return Err(refuse("the store of the verdicts is not open"));
    };
    let git = projects.git(&project);
    if !git.exists() {
        return Err(refuse(format!(
            "{} is not checked out. Call project_sync first",
            project.name
        )));
    }
    let head = git
        .ok(&["rev-parse", "--verify", "-q", "HEAD^{commit}"], false)
        .await
        .map_err(|_| refuse(format!("{} has no HEAD commit", project.name)))?;
    let head = head.trim().to_owned();
    let results = check(&git, &project, &call).await;
    let shown: Vec<Value> = results.iter().map(Checked::json).collect();
    let passed = results.iter().filter(|r| r.unchecked.is_none()).count();
    let decision = no_change::decide(call.remaining.len(), handles, passed);
    if let Some(refusal) = decision.refusal() {
        return Err(refuse(format!(
            "{refusal}. The evidence: {}",
            Value::Array(shown)
        )));
    }
    debug_assert_eq!(decision, Decision::Concluded);
    let evidence = Value::Array(shown.clone()).to_string();
    let subject_id = call.subject.id();
    let id = stores.add_verdict(&NewVerdict {
        project: &project.name,
        subject_kind: call.subject.kind(),
        subject_id: &subject_id,
        reason: call.reason.as_str(),
        evidence: &evidence,
        head: &head,
        summary: &call.summary,
        run_id,
        at_ms: jiff::Timestamp::now().as_millisecond(),
    })?;
    Ok(json!({
        "concluded": true,
        "verdict": id,
        "project": project.name,
        "subject": call.subject.line(),
        "reason": call.reason.as_str(),
        "head": head,
        "evidence": shown,
        "note": format!(
            "This ends the work on {} as a success. Nothing more is needed for it.",
            call.subject.line()
        ),
    }))
}

/// The tool, when the store of the verdicts is open.
#[must_use]
pub fn no_change_needed(projects: &Arc<Projects>) -> Option<Arc<dyn Tool>> {
    projects.verdicts.as_ref()?;
    let shared = Arc::clone(projects);
    let reasons: Vec<&str> = Reason::ALL.iter().map(|r| r.as_str()).collect();
    let tool = FnTool::with_context(
        "no_change_needed",
        told(projects, DESCRIPTION),
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string"},
                "subject": {
                    "type": "object",
                    "description": "Exactly one of `issue`, `pull`, `post` or `idea`.",
                    "properties": {
                        "issue": {"type": "integer"},
                        "pull": {"type": "integer"},
                        "post": {"type": "string"},
                        "idea": {"type": "integer"},
                    },
                },
                "reason": {"type": "string", "enum": reasons},
                "evidence": {
                    "type": "array",
                    "maxItems": MAX_EVIDENCE,
                    "description": "Each handle is {\"commit\": id}, {\"path\": p, \"line\": n}, {\"issue\": n} or {\"pull\": n}.",
                    "items": {"type": "object"},
                },
                "remaining": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Each part of the subject that still needs a change. [] when nothing remains.",
                },
                "summary": {"type": "string", "maxLength": MAX_SUMMARY},
            },
            "required": ["project", "subject", "reason", "evidence", "remaining", "summary"],
        }),
        move |input, ctx| {
            let projects = Arc::clone(&shared);
            async move { conclude(&projects, &input, ctx.run_id.as_str()).await }
        },
    )
    .effect(ToolEffect::Internal)
    .shared();
    Some(tool)
}

/// One verdict as a read shows it.
#[must_use]
pub fn shown(verdict: &Verdict) -> Value {
    json!({
        "id": verdict.id,
        "project": verdict.project,
        "subject": format!("{} {}", verdict.subject_kind, verdict.subject_id),
        "reason": verdict.reason,
        "evidence": serde_json::from_str::<Value>(&verdict.evidence).unwrap_or(Value::Null),
        "head": verdict.head,
        "summary": no_change::clip(&verdict.summary, MAX_SUMMARY),
        "at": verdict.at_ms,
        "superseded": verdict.superseded,
    })
}

/// The tick log words for the verdicts of one run that stand, such as
/// `concluded: no change needed (already_fixed) for issue 412 in app`.
/// `None` when the run kept none, or took each one back. Only the tick log
/// reads it.
#[cfg(feature = "self-debug")]
#[must_use]
pub fn concluded(verdicts: &[Verdict]) -> Option<String> {
    let standing: Vec<String> = verdicts
        .iter()
        .filter(|verdict| !verdict.superseded)
        .map(|verdict| {
            format!(
                "no change needed ({}) for {} {} in {}",
                verdict.reason, verdict.subject_kind, verdict.subject_id, verdict.project
            )
        })
        .collect();
    (!standing.is_empty()).then(|| format!("concluded: {}", standing.join(", ")))
}

impl Projects {
    /// The tools with the store of the verdicts.
    #[must_use]
    pub fn with_verdicts(mut self, stores: Arc<littleguy_stores::SqliteStores>) -> Self {
        self.verdicts = Some(stores);
        self
    }

    /// The newest verdicts of `project`, for `project_status`.
    pub(super) fn verdict_status(&self, project: &Project) -> Option<Value> {
        let stores = self.verdicts.as_ref()?;
        match stores.verdicts(Some(&project.name), STATUS_VERDICTS) {
            Ok(rows) => Some(Value::Array(rows.iter().map(shown).collect())),
            Err(error) => Some(json!({"error": error.message()})),
        }
    }

    /// Marks the verdicts of `run` in `project` superseded after a push.
    pub(super) fn supersede(&self, run: &str, project: &Project) {
        if let Some(stores) = &self.verdicts
            && let Err(error) = stores.supersede_verdicts(run, &project.name)
        {
            tracing::warn!(%error, "a verdict did not take its push");
        }
    }
}

#[cfg(test)]
mod tests;
