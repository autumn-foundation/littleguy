//! Task skills: a skill written for one task from the metaskill (ADR
//! `a-metaskill-writes-the-skill`).
//!
//! With `[skills] mode = "metaskill"`, a task with steps gets a skill of
//! its own. The gate asks whether a message is such a task. With no gate
//! that can ask, the assistant calls `write_task_skill` itself. Either way,
//! one model call reads the metaskill, the task, the tools and the names of
//! the kept skills, and writes the skill. It never sees an earlier task
//! skill, so a detail of one task cannot leak into the next.
//!
//! The skill reaches the turn as a block under the gate line, or as the
//! answer of the tool. It is never a file, and it is dropped after the
//! turn. A `task_skills` row keeps the text, the version of the metaskill
//! and the cost, as evidence for the metaskill.

use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, ErrorKind, FnTool, TokenUsage, Tool, ToolEffect,
};
use littleguy_stores::SqliteStores;
use littleguy_stores::task_skills::{NewTaskSkill, WriteUsage};
use serde_json::json;

use crate::plans::SkillsDir;

/// The tool that writes a task skill.
pub const TOOL: &str = "write_task_skill";

/// The most characters of a task that the writer reads.
const MAX_TASK_CHARS: usize = 4_000;

/// The most tools that the writer reads.
const MAX_TOOLS: usize = 80;

/// The most characters of the summary of one tool.
const MAX_TOOL_CHARS: usize = 160;

/// What the writer is told.
const SYSTEM: &str = "You write a skill for one task, from a metaskill. The \
    metaskill says how to write a good skill. Follow it. The skill is for \
    this task only, and it is dropped after the task, so never state a \
    detail of this task as a rule for every task. Write numbered steps. \
    Name the tool that each step calls, from the tools listed. Say how to \
    check the result, and how to repair it once if the check fails. When a \
    kept skill fits a step, tell the assistant to read it with load_skill \
    instead of writing its steps again. Answer with the skill only, in \
    markdown, in 400 words or fewer.";

/// The first sentence of `text`, cut after a whole word at
/// [`MAX_TOOL_CHARS`].
fn summary(text: &str) -> String {
    let first = text
        .split_inclusive(['.', '\n'])
        .next()
        .unwrap_or(text)
        .trim();
    littleguy_core::word_cut::cut(first, MAX_TOOL_CHARS)
}

/// The name and summary of each tool of `tools`, without the writer.
#[must_use]
pub fn listed(tools: &[Arc<dyn Tool>]) -> Vec<(String, String)> {
    tools
        .iter()
        .filter(|tool| tool.name() != TOOL)
        .map(|tool| (tool.name().to_owned(), summary(tool.description())))
        .collect()
}

/// The request of the writer: the metaskill, the task, the tools and the
/// names of the kept skills. The metaskill goes under the heading of the
/// request, so its own title is cut.
#[must_use]
pub fn request(metaskill: &str, task: &str, tools: &[(String, String)], kept: &[String]) -> String {
    let task: String = task.trim().chars().take(MAX_TASK_CHARS).collect();
    let tools = if tools.is_empty() {
        String::from("(none listed)")
    } else {
        tools
            .iter()
            .take(MAX_TOOLS)
            .map(|(name, about)| format!("- {name}: {about}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let kept = if kept.is_empty() {
        String::from("(none)")
    } else {
        kept.join(", ")
    };
    format!(
        "# Metaskill\n\n{}\n\n# Task\n\n{task}\n\n# Tools\n\n{tools}\n\n# Kept skills\n\n{kept}\n",
        littleguy_core::metaskill::untitled(metaskill)
    )
}

/// A task skill as the writer wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The text, as it goes into a block.
    pub text: String,
    /// The model that wrote it.
    pub model: String,
    /// The usage of the call.
    pub usage: Option<WriteUsage>,
}

/// Asks `model` for the skill of `user`. A failed call, or an answer with
/// no text, is an error.
async fn ask(model: &dyn AgentModel, user: String) -> Result<Written, String> {
    let request = ChatRequest {
        messages: vec![
            ChatMessage::text(ChatRole::System, SYSTEM),
            ChatMessage::text(ChatRole::User, user),
        ],
        tools: Vec::new(),
        // No output cap: a reasoning model thinks first (ADR 0034).
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    let response = model
        .chat(&request)
        .await
        .map_err(|error| error.to_string())?;
    let answer: String = response
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let usage = WriteUsage {
        input_tokens: u64::from(response.usage.input_tokens),
        output_tokens: u64::from(response.usage.output_tokens),
        cost_usd_micros: model.cost_usd_micros(&response.usage),
    };
    let text = littleguy_core::task_skill::clean(&answer)
        .ok_or_else(|| String::from("the writer answered with no skill"))?;
    Ok(Written {
        text,
        model: model.model_id().unwrap_or("unnamed").to_owned(),
        usage: Some(usage),
    })
}

/// The writer of task skills, shared by the gate and the tool.
#[derive(Clone)]
pub struct Writer {
    model: Arc<dyn AgentModel>,
    stores: Arc<SqliteStores>,
    skills: SkillsDir,
    kept_load: bool,
    tools: Arc<std::sync::RwLock<Vec<(String, String)>>>,
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writer")
            .field("model", &self.model.model_id())
            .field("skills", &self.skills)
            .finish_non_exhaustive()
    }
}

impl Writer {
    /// A writer that asks `model`, keeps its rows in `stores`, and reads the
    /// metaskill and the kept skills of `skills`. It names the kept skills
    /// only when `kept_load`: with no `[refine]` section the run has no
    /// `load_skill`, so a task skill must not send the assistant to one.
    #[must_use]
    pub fn new(
        model: Arc<dyn AgentModel>,
        stores: Arc<SqliteStores>,
        skills: SkillsDir,
        kept_load: bool,
    ) -> Self {
        Self {
            model,
            stores,
            skills,
            kept_load,
            tools: Arc::default(),
        }
    }

    /// Sets the tools that the writer lists. The tools of a run are known
    /// only after the writer's own tool is made, so they come last.
    pub fn set_tools(&self, tools: Vec<(String, String)>) {
        *self
            .tools
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tools;
    }

    /// The tools that the writer lists.
    fn tools(&self) -> Vec<(String, String)> {
        self.tools
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Writes the skill of `task` from the metaskill, keeps its row under
    /// `key`, and returns its text. A key that has a row returns that text
    /// and calls no model. `source` is
    /// [`littleguy_stores::task_skills::FROM_GATE`] or
    /// [`littleguy_stores::task_skills::FROM_TOOL`].
    ///
    /// # Errors
    ///
    /// Returns an error when the skills folder, the store or the model
    /// fails.
    pub async fn write(
        &self,
        key: &str,
        source: &str,
        task: &str,
        at_ms: i64,
    ) -> Result<String, String> {
        if let Some(kept) = self
            .stores
            .task_skill_by_key(key)
            .map_err(|error| error.to_string())?
        {
            return Ok(kept);
        }
        let dir = self
            .skills
            .get()
            .ok_or_else(|| String::from("the agent has no skills folder"))?;
        let metaskill = crate::metaskill::load(&dir).map_err(|error| format!("{error:#}"))?;
        let kept: Vec<String> = if self.kept_load {
            crate::skills::load(&dir)
                .map(|shelf| shelf.skills.into_iter().map(|skill| skill.name).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let user = request(metaskill.in_use(), task, &self.tools(), &kept);
        let written = ask(self.model.as_ref(), user).await?;
        let digest = format!("{:016x}", crate::fnv::fnv1a(task.trim()));
        self.stores
            .add_task_skill(&NewTaskSkill {
                key,
                source,
                task_digest: &digest,
                metaskill: &metaskill.digest,
                text: &written.text,
                model: &written.model,
                usage: written.usage,
                at_ms,
            })
            .map_err(|error| error.to_string())?;
        Ok(written.text)
    }
}

/// The key of the task skill that the call `ctx` writes: its run, then
/// its call key.
///
/// A retry finds its row by this key. The op settles the rows of its tool
/// calls by the run that each key starts with. The call key of the engine
/// is a hash that holds no run, so the run goes first (issue #474).
#[must_use]
pub fn row_key(ctx: &autumn_harvest_agent::ToolContext) -> String {
    format!("{}:{}", ctx.run_id.as_str(), littleguy_core::call_key(ctx))
}

/// `write_task_skill`: a skill for the task at hand, from the metaskill.
#[must_use]
pub fn tool(writer: &Writer) -> Arc<dyn Tool> {
    let writer = writer.clone();
    FnTool::with_context(
        TOOL,
        "Write a skill for the task at hand, from your metaskill: numbered \
         steps with the tool of each step, a check and one repair. Call it \
         once, at the start of a task with several steps that no kept skill \
         covers. Give the task in your own words, with what the person asked \
         for and what you know of it. The skill is for this task only: follow \
         it, and it is dropped after the task.",
        json!({
            "type": "object",
            "properties": {
                "task": {"type": "string", "description": "The task, in your own words."},
            },
            "required": ["task"],
        }),
        move |input, ctx| {
            let writer = writer.clone();
            async move {
                let task = littleguy_core::tool_args::text(&input, "task")
                    .map_err(|problem| AgentError::new(ErrorKind::Tool, problem))?
                    .trim();
                if task.is_empty() {
                    return Err(AgentError::new(
                        ErrorKind::Tool,
                        "`task` is empty: name the task",
                    ));
                }
                let key = row_key(&ctx);
                let at_ms = jiff::Timestamp::now().as_millisecond();
                let text = writer
                    .write(&key, littleguy_stores::task_skills::FROM_TOOL, task, at_ms)
                    .await
                    .map_err(|error| AgentError::new(ErrorKind::Tool, error))?;
                Ok(json!({"task_skill": text}))
            }
        },
    )
    .effect(ToolEffect::Internal)
    // The store keys each write by the call key, so a call that a
    // restart starts again lands once (issue #474).
    .idempotent()
    .shared()
}

/// The tool that calls a catalog tool by its name.
const CATALOG_CALL: &str = littleguy_core::catalog::EXECUTE_TOOL;

/// What a dropped result of `write_task_skill` says to the model.
const DROPPED_RESULT: &str = "[littleguy dropped this task skill: it was for an earlier task \
     only. Write a new one for a new task.]";

/// The index of the last assistant message with no tool call: the answer
/// that ended the last finished message.
fn boundary(messages: &[ChatMessage]) -> Option<usize> {
    messages.iter().rposition(|message| {
        message.role == ChatRole::Assistant
            && !message
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall { .. }))
    })
}

/// Whether `call` writes a task skill, by its name or through the catalog.
fn writes_skill(call: &crate::tool_pairs::Call<'_>) -> bool {
    call.name == TOOL || (call.name == CATALOG_CALL && call.arguments["name"] == TOOL)
}

/// The message at `index` with its task skill dropped: the block at the
/// head of a user message, or each result of a call that writes a task
/// skill. `None` when nothing changes.
fn without_skill(
    index: usize,
    message: &ChatMessage,
    pairs: &crate::tool_pairs::Pairs<'_>,
) -> Option<ChatMessage> {
    let mut out: Option<ChatMessage> = None;
    for (slot, part) in message.content.iter().enumerate() {
        let changed = match part {
            ContentPart::Text(text) if message.role == ChatRole::User => {
                littleguy_core::task_skill::dropped(text).map(ContentPart::Text)
            }
            ContentPart::ToolResult {
                tool_call_id,
                content,
            } if pairs.answered((index, slot)).is_some_and(writes_skill)
                && content != DROPPED_RESULT =>
            {
                Some(ContentPart::ToolResult {
                    tool_call_id: tool_call_id.clone(),
                    content: String::from(DROPPED_RESULT),
                })
            }
            _ => None,
        };
        if let Some(part) = changed {
            out.get_or_insert_with(|| message.clone()).content[slot] = part;
        }
    }
    out
}

/// `messages` with each task skill of a finished message dropped, or `None`
/// when nothing changes (ADR `a-metaskill-writes-the-skill`).
///
/// A task skill is for its own task. Its message ends at the last answer
/// with no tool call, so each block and each `write_task_skill` result
/// before that answer goes. Inside a message nothing moves, so each
/// request of the op sends the same prefix, and the provider cache holds.
#[must_use]
pub fn dropped(messages: &[ChatMessage]) -> Option<Vec<ChatMessage>> {
    let end = boundary(messages)?;
    let pairs = crate::tool_pairs::Pairs::of(&messages[..end]);
    let mut out: Option<Vec<ChatMessage>> = None;
    for (index, message) in messages[..end].iter().enumerate() {
        if let Some(message) = without_skill(index, message, &pairs) {
            out.get_or_insert_with(|| messages.to_vec())[index] = message;
        }
    }
    out
}

/// `model` with the task skills of finished messages dropped from each
/// request. The engine keeps them in its history and transcript.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    Arc::new(Dropping { inner: model })
}

/// A model that drops the task skills of finished messages.
#[derive(Debug)]
struct Dropping {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
}

impl Dropping {
    /// `request` without old task skills, or `None` when nothing changes.
    fn dropped(request: &ChatRequest) -> Option<ChatRequest> {
        dropped(&request.messages)
            .map(|messages| crate::request_parts::with_messages(request, messages))
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Dropping {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match Self::dropped(request) {
                Some(request) => self.inner.chat(&request).await,
                None => self.inner.chat(request).await,
            }
        })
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
        Box::pin(async move {
            match Self::dropped(request) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;
