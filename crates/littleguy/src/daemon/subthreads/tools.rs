//! The tools of the main chat for its side threads (ADR
//! `a-littleguy-has-side-threads`).
//!
//! `threads` lists the threads, opens one for a job, writes to it, stops it
//! and archives it. It only writes rows, and the host runs them. So the main
//! chat goes on at once. `read_thread` lists and reads the threads, and
//! `take_thread_files` merges the files of one into the workspace.
//!
//! A side thread has none of these tools, so threads never nest.

use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{
    AgentError, ErrorKind, FnTool, Tool, ToolContext, ToolEffect, WorkspaceHandle,
};
use littleguy_core::refusal::refused;
use littleguy_core::subthread::{Event, Phase};
use littleguy_core::{SubthreadId, call_key, tool_args};
use littleguy_stores::SqliteStores;
use littleguy_stores::subthread_asks::{Asked, Asker};
use littleguy_stores::subthreads::{Moved, Opener, Subthread};
use serde_json::{Value, json};

use super::files::{differing, merged};
use super::{HostLink, Threads, entry_of, now_ms};
use crate::subthreads::lookup::{DEFAULT_TURNS, MAX_TURNS, shown};
use crate::subthreads::name_from;

/// What the tools share with the main daemon.
#[derive(Debug, Clone)]
pub struct Main {
    /// The memory store, which holds the rows of the threads.
    pub stores: Arc<SqliteStores>,
    /// The way to the threads.
    pub host: HostLink,
    /// The marks of the main chat.
    pub mark: Arc<crate::guard::Untrusted>,
    /// Whether a person watches the run of each call.
    pub watched: Arc<crate::ticks::Watched>,
    /// Whether the end of a turn wakes the main chat.
    pub reports: bool,
}

/// The tools over `main`. With `files`, the main chat has a workspace.
#[must_use]
pub fn tools(main: &Main, files: bool) -> Vec<Arc<dyn Tool>> {
    let mut tools = vec![threads(main), read_thread(main)];
    if files {
        tools.push(take_files(main));
    }
    tools
}

fn failed(error: &anyhow::Error) -> AgentError {
    AgentError::new(ErrorKind::Tool, format!("{error:#}"))
}

/// The field `thread` of `input`, a number or `"#3"`.
fn number(input: &Value) -> Result<SubthreadId, AgentError> {
    let field = &input["thread"];
    let text = || field.as_str()?.trim().trim_start_matches('#').parse().ok();
    tool_args::whole(field)
        .or_else(text)
        .and_then(|number| u32::try_from(number).ok())
        .and_then(|number| SubthreadId::new(number).ok())
        .ok_or_else(|| refused("`thread` must be the number of a side thread"))
}

/// The field `name` of `input`, with some text in it.
fn filled<'a>(input: &'a Value, name: &str) -> Result<&'a str, AgentError> {
    let text = tool_args::text(input, name).map_err(refused)?.trim();
    if text.is_empty() {
        return Err(refused(format!("`{name}` is empty")));
    }
    Ok(text)
}

/// The field `name` of `input` as a list of paths. A missing one is empty.
fn paths(input: &Value, name: &str) -> Result<Vec<String>, AgentError> {
    match &input[name] {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| refused(format!("`{name}` must hold paths"))),
        _ => Err(refused(format!("`{name}` must be a list of paths"))),
    }
}

/// `thread` as the model reads it.
fn row(thread: &Subthread) -> Value {
    let entry = entry_of(thread);
    let mut row = json!({
        "thread": thread.id.get(),
        "name": entry.name(),
        "state": entry.phase.label(),
        "project": thread.project,
        "opened_by": match thread.opener {
            Opener::Owner => "owner",
            Opener::Assistant => "you",
        },
    });
    if entry.unanswered > 0 {
        row["messages_with_no_answer"] = json!(entry.unanswered);
    }
    // The words are of `lg`, so they bring no text from outside.
    if let Some(stop) = entry.early_stop {
        row["stopped_early"] = json!(stop.reason);
    }
    row
}

impl Main {
    /// `thread` as the model reads it, with the tool call that it runs now.
    /// Only `read_thread` shows it: a call can hold text from outside, and
    /// that tool marks its result.
    fn seen(&self, thread: &Subthread) -> Value {
        let mut row = row(thread);
        let step = self.host.get().and_then(|host| host.entry(thread).step);
        if let Some(step) = step {
            row["doing"] = json!(step.line(now_ms()));
        }
        row
    }

    fn threads(&self) -> Result<Arc<Threads>, AgentError> {
        self.host
            .get()
            .ok_or_else(|| refused("the side threads did not start yet"))
    }

    /// The thread that took the message `asked`, or why none did.
    fn taken(&self, asked: Asked) -> Result<Subthread, AgentError> {
        let name = |thread: &Subthread| format!("{} ({})", thread.id, entry_of(thread).name());
        Err(refused(match asked {
            Asked::Waits(thread) => {
                self.threads()?.poke(thread.id);
                return Ok(thread);
            }
            Asked::Repeat(thread) => format!(
                "side thread {} has the same message already. Read it with read_thread, or \
                 archive it first",
                name(&thread)
            ),
            Asked::OfOwner(thread) => format!(
                "the owner opened side thread {}. You write in it only in a turn where the owner \
                 asks you to, and only the owner stops or archives it",
                name(&thread)
            ),
            Asked::Archived(thread) => {
                format!("side thread {} is archived. Open a new one", name(&thread))
            }
            Asked::Unknown => String::from("no side thread has that number"),
        }))
    }

    /// What `threads` answers to `input`.
    async fn act(&self, input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let key = call_key(ctx);
        let asker = Asker {
            key: &key,
            attended: littleguy_core::subthread::attended(
                true,
                self.watched.holds(ctx.run_id.as_str()),
            ),
            marks: self.mark.marks(),
            now_ms: now_ms(),
        };
        let started = |thread: &Subthread| {
            // A thread of the owner reports to the owner, in its own chat.
            let reports = self.reports && thread.opener == Opener::Assistant;
            let next = if reports {
                "It works on its own now, and its answer wakes you. Do not wait for it."
            } else {
                "It works on its own now. Read its answer later with read_thread."
            };
            json!({"thread": thread.id.get(), "name": entry_of(thread).name(), "next": next})
        };
        match tool_args::text(input, "action").map_err(refused)? {
            "list" => Ok(json!({"threads": self.listed(row)?})),
            "open" => {
                let brief = filled(input, "message")?;
                let named = input["name"].as_str().unwrap_or(brief);
                let title = name_from(named).or_else(|| name_from(brief));
                let files = ctx.workspace.as_ref().map(WorkspaceHandle::snapshot);
                let open = || self.stores.open_asked(title.as_deref(), brief, &asker);
                let sent = self.threads()?.open_with_files(files, open).await?;
                Ok(started(&self.taken(sent)?))
            }
            "message" => {
                let text = filled(input, "message")?;
                let sent = self.stores.ask_subthread(number(input)?, text, &asker)?;
                Ok(started(&self.taken(sent)?))
            }
            "stop" => {
                let id = number(input)?;
                match self.stores.stop_asked(id)? {
                    Asked::Waits(thread) => {
                        self.threads()?.stop(id);
                        Ok(json!({"thread": thread.id.get(), "stopped": true}))
                    }
                    other => self.taken(other).map(|thread| row(&thread)),
                }
            }
            "archive" => {
                let id = number(input)?;
                let row = self.archive(id)?;
                if let Some(threads) = self.host.get() {
                    threads.tidy_beside(id);
                }
                Ok(row)
            }
            other => Err(refused(format!(
                "there is no action `{other}`. Use one of: list, open, message, stop, archive"
            ))),
        }
    }

    /// The threads that are not archived, each one as `shown` gives it.
    fn listed(&self, shown: impl Fn(&Subthread) -> Value) -> Result<Vec<Value>, AgentError> {
        let threads = self.stores.subthreads()?;
        let live = threads
            .iter()
            .filter(|thread| thread.phase != Phase::Archived);
        Ok(live.map(shown).collect())
    }

    /// Archives the thread `id`, when the assistant opened it and it rests.
    fn archive(&self, id: SubthreadId) -> Result<Value, AgentError> {
        let Some(thread) = self.stores.subthread(id)? else {
            return Err(refused("no side thread has that number"));
        };
        if thread.opener == Opener::Owner {
            return self
                .taken(Asked::OfOwner(thread))
                .map(|thread| row(&thread));
        }
        if thread.phase == Phase::Archived {
            return Ok(row(&thread));
        }
        match self.stores.move_subthread(id, Event::Archive, now_ms())? {
            Moved::Done(thread) => Ok(row(&thread)),
            Moved::Refused(thread) if thread.phase == Phase::Idle => Err(refused(format!(
                "side thread {id} has a queued message. Stop it first, or wait until its turn ends"
            ))),
            Moved::Refused(thread) => Err(refused(format!(
                "side thread {id} is {}. Stop it first, or wait until its turn ends",
                entry_of(&thread).phase.label()
            ))),
            Moved::Unknown => Err(refused("no side thread has that number")),
        }
    }

    /// What `read_thread` answers to `input`.
    async fn read(&self, input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        if input["thread"].is_null() {
            let threads = self.listed(|thread| self.seen(thread))?;
            return Ok(json!({"threads": threads}));
        }
        let id = number(input)?;
        let Some(thread) = self.stores.subthread(id)? else {
            return Err(refused("no side thread has that number"));
        };
        let host = self.threads()?;
        let sides = host.sides(id, &call_key(ctx)).await;
        if let Some(path) = input["file"].as_str() {
            let sides = sides.map_err(|error| failed(&error))?;
            let file = sides
                .thread
                .get(path)
                .ok_or_else(|| refused(format!("side thread {id} has no file {path}")))?;
            let text = String::from_utf8(file.data.clone())
                .map_err(|_| refused(format!("{path} is not a text")))?;
            return Ok(json!({"thread": id.get(), "file": path, "text": text}));
        }
        let find = input["find"]
            .as_str()
            .map(str::trim)
            .filter(|f| !f.is_empty());
        let last = tool_args::whole_u64(&input["last"])
            .and_then(|last| usize::try_from(last).ok())
            .unwrap_or(DEFAULT_TURNS)
            .clamp(1, MAX_TURNS);
        let conversation = host
            .conversation(id)
            .await
            .map_err(|error| failed(&error))?;
        let state = conversation.as_deref().map(super::Conversation::state);
        let turns = super::super::turns_at(state);
        let mut answer = self.seen(&thread);
        if let Some(state) = state
            && let Some(turn) = self.stores.turn_of(id)?
            && let Some(error) = super::report::failure_at(state, turn.failures_before)
        {
            answer["last_error"] = json!(error);
        }
        answer["turns"] = json!(shown(&turns, find, last));
        match sides {
            Ok(sides) => answer["changed_files"] = json!(sides.changed()),
            Err(error) => answer["files_error"] = json!(format!("{error:#}")),
        }
        if thread.phase == Phase::Waiting {
            answer["note"] = json!("It waits until the owner decides its request.");
        }
        Ok(answer)
    }

    /// What `take_thread_files` answers to `input`.
    async fn take(&self, input: &Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let id = number(input)?;
        let (keep, take) = (paths(input, "keep_mine")?, paths(input, "take_theirs")?);
        let workspace = ctx
            .workspace
            .as_ref()
            .ok_or_else(|| refused("this run has no workspace"))?;
        let key = call_key(ctx);
        let host = self.threads()?;
        let sides = host.sides(id, &key).await.map_err(|error| failed(&error))?;
        let mine = workspace.snapshot();
        let thread = sides.thread.files();
        let files = match merged(sides.base.files(), mine.files(), thread, &keep, &take) {
            Ok(files) => files,
            Err(conflicts) => {
                return Ok(json!({
                    "merged": false,
                    "conflicts": conflicts,
                    "next": "You and the thread both changed these files, so nothing changed. \
                             Compare them: read_file reads yours, and read_thread with `file` \
                             reads the one of the thread. Then call again with each path in \
                             keep_mine or take_theirs.",
                }));
            }
        };
        let changed = differing(mine.files(), &files);
        workspace.with(|workspace| {
            for path in &changed {
                match files.get(path) {
                    Some(file) => workspace.write_file(path, file.clone())?,
                    None => {
                        workspace.remove(path);
                    }
                }
            }
            Ok::<_, AgentError>(())
        })?;
        // An error here saves no workspace, so the call can run again.
        host.took(id, &key, &sides.thread)
            .await
            .map_err(|error| failed(&error))?;
        Ok(json!({"merged": true, "changed": changed}))
    }
}

/// What the model reads about `threads`.
const THREADS: &str = "Give a job to a side thread of yours. It is you, in a conversation of its \
    own beside this one: it shares your memory, skills and tools, starts with a copy of your \
    workspace files, and does not see this chat. Use it for a job that takes many steps or that \
    can run while you go on, and one thread for each job. A small job you do here. One action \
    per call:\n\
    - list: each open thread with its number, name, state, project and who opened it. Use it to \
    find the threads that a message is for, and to see whether one has messages that got no \
    answer, such as after an error of the model provider, or stopped_early.\n\
    - open (message, name): open a thread for a job. The message is all that it knows, so say the \
    goal, what you know already, and what to give back.\n\
    - message (thread, message): send a message to a thread, for more work or a correction. It \
    waits until the turn of the thread ends. In a thread that the owner opened, write only what \
    the owner asks you to pass on. For more than one thread, make one call for each.\n\
    - stop (thread): end the turn of a thread that you opened. It gives no report.\n\
    - archive (thread): put a thread that you opened away when its job is done.";

/// The `threads` tool over `main`.
fn threads(main: &Main) -> Arc<dyn Tool> {
    let main = main.clone();
    FnTool::with_context(
        "threads",
        THREADS,
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "open", "message", "stop", "archive"]},
                "thread": {"type": "integer", "minimum": 1, "description": "The number of the thread."},
                "message": {"type": "string", "description": "For open: the job. For message: the text."},
                "name": {"type": "string", "description": "For open: a short name for the owner."},
            },
            "required": ["action"],
        }),
        move |input: Value, ctx: ToolContext| {
            let main = main.clone();
            async move { main.act(&input, &ctx).await }
        },
    )
    .effect(ToolEffect::Internal)
    // A new thread starts with the files as they are now.
    .uses_workspace()
    .idempotent()
    .shared()
}

/// The `read_thread` tool over `main`.
fn read_thread(main: &Main) -> Arc<dyn Tool> {
    let main = main.clone();
    FnTool::with_context(
        "read_thread",
        format!(
            "Read a side thread: its state, what it does now, its turns, `last_error` if it failed, and the files that it \
             changed. Without `thread`, list the threads, also those that the owner opened. `find` keeps only the \
             turns with those words. `last` sets how many turns, {DEFAULT_TURNS} when left out \
             and at most {MAX_TURNS}. `file` reads one file of the thread in place of its turns."
        ),
        json!({
            "type": "object",
            "properties": {
                "thread": {"type": "integer", "minimum": 1},
                "find": {"type": "string"},
                "last": {"type": "integer", "minimum": 1, "maximum": MAX_TURNS},
                "file": {"type": "string"},
            },
        }),
        move |input: Value, ctx: ToolContext| {
            let main = main.clone();
            async move { main.read(&input, &ctx).await }
        },
    )
    .label(labels::UNTRUSTED_INPUT)
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .shared()
}

/// The `take_thread_files` tool over `main`.
fn take_files(main: &Main) -> Arc<dyn Tool> {
    let main = main.clone();
    FnTool::with_context(
        "take_thread_files",
        "Bring the files that a side thread changed into your workspace. Your own changes since \
         the thread started stay. When you both changed one file, nothing changes and the answer \
         names the files. Call again then, with each of those paths in `keep_mine` or in \
         `take_theirs`.",
        json!({
            "type": "object",
            "properties": {
                "thread": {"type": "integer", "minimum": 1},
                "keep_mine": {"type": "array", "items": {"type": "string"}},
                "take_theirs": {"type": "array", "items": {"type": "string"}},
            },
            "required": ["thread"],
        }),
        move |input: Value, ctx: ToolContext| {
            let main = main.clone();
            async move { main.take(&input, &ctx).await }
        },
    )
    .label(labels::UNTRUSTED_INPUT)
    .effect(ToolEffect::Write)
    .uses_workspace()
    .idempotent()
    .shared()
}
