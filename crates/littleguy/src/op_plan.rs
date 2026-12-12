//! The plan of an op (ADR `the-harness-fits-the-model`). Feature `op_plan`.
//!
//! arXiv 2609.20804 found that a plan tool keeps a weak model working past
//! its first look, and saves cost on a strong one. So an op keeps one plan:
//!
//! - The `update_plan` tool takes the whole plan. It changes nothing, so a
//!   tick may call it.
//! - A model wrapper finds the newest plan of the op in the request and
//!   shows it in a user message at the tail. The block never enters the
//!   history of the engine, and the Claude adapter keeps it out of the
//!   cached prefix.
//! - Once the op called a tool and has no plan, the tail asks for one in
//!   one line. An op that calls no tool sees no block.
//! - The save turn of a context reset asks the model to end its notes with
//!   the plan. After the reset, the wrapper reads it back from the notes.
//!
//! The wrapper keeps no state. The engine records each call, so a replay
//! and a retry show the same block.

use std::sync::Arc;

use autumn_harvest_agent::context_reset::{RESET_NOTICE, RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, ErrorKind, FnTool, TokenUsage, Tool, ToolEffect,
};
use littleguy_core::PlanOps;
use littleguy_core::op_plan::{self, MAX_PLAN_BYTES, Plan, UPDATE_PLAN_TOOL};
use serde_json::json;

/// The prefix of each project tool name (ADR `coding-in-a-project`).
const PROJECT_TOOL_PREFIX: &str = "project_";

/// The `update_plan` tool.
#[must_use]
pub fn tool() -> Arc<dyn Tool> {
    FnTool::new(
        UPDATE_PLAN_TOOL,
        format!(
            "Keep the plan of this task: give the whole plan each time, as a list of short \
             steps, each todo, doing or done, with at most one doing. Write one when a task \
             takes more than a few steps, and update it when a step ends or the plan \
             changes. The plan shows at the end of each request. At most {MAX_PLAN_BYTES} \
             bytes."
        ),
        json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "step": {"type": "string"},
                            "status": {"type": "string", "enum": ["todo", "doing", "done"]},
                        },
                        "required": ["step", "status"],
                    },
                },
            },
            "required": ["steps"],
        }),
        |input| async move {
            let plan = Plan::from_input(&input)
                .map_err(|why| AgentError::new(ErrorKind::Tool, why.to_string()))?;
            Ok(json!({"ok": true, "steps": plan.steps().len()}))
        },
    )
    .effect(ToolEffect::ReadOnly)
    .shared()
}

/// What the wrapper reads from the current op of a request.
#[derive(Debug, Default, PartialEq, Eq)]
struct Op {
    /// The newest plan: from an `update_plan` call or from restored notes.
    plan: Option<Plan>,
    /// Whether the op called a tool, the restored notes aside.
    called: bool,
    /// Whether the op called a project tool.
    project: bool,
    /// Whether the op is a tick.
    tick: bool,
}

/// The index of the message that opens the current op: the first user
/// message after the last answer with no tool call.
fn opening(messages: &[ChatMessage]) -> Option<usize> {
    let start = messages
        .iter()
        .rposition(|message| {
            message.role == ChatRole::Assistant
                && !message
                    .content
                    .iter()
                    .any(|part| matches!(part, ContentPart::ToolCall { .. }))
        })
        .map_or(0, |answer| answer + 1);
    messages
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, message)| message.role == ChatRole::User)
        .map(|(at, _)| at)
}

/// The first text of `message`.
fn first_text(message: &ChatMessage) -> Option<&str> {
    message.content.iter().find_map(|part| match part {
        ContentPart::Text(text) => Some(text.as_str()),
        _ => None,
    })
}

/// What the current op of `messages` holds.
fn read_op(messages: &[ChatMessage]) -> Op {
    let Some(start) = opening(messages) else {
        return Op::default();
    };
    let mut op = Op {
        tick: first_text(&messages[start]).is_some_and(crate::wake::is_tick),
        ..Op::default()
    };
    for part in messages[start..]
        .iter()
        .flat_map(|message| &message.content)
    {
        let ContentPart::ToolCall {
            id,
            name,
            arguments,
        } = part
        else {
            continue;
        };
        if id == RESTORED_CALL_ID && name == SAVE_PROGRESS_TOOL {
            if let Some(plan) = arguments
                .get("notes")
                .and_then(serde_json::Value::as_str)
                .and_then(Plan::from_notes)
            {
                op.plan = Some(plan);
            }
            continue;
        }
        op.called = true;
        op.project |= name.starts_with(PROJECT_TOOL_PREFIX);
        if name == UPDATE_PLAN_TOOL
            && let Ok(plan) = Plan::from_input(arguments)
        {
            op.plan = Some(plan);
        }
    }
    op
}

/// Whether `message` is the save turn notice of the engine.
fn is_notice(message: &ChatMessage) -> bool {
    message.role == ChatRole::User
        && message
            .content
            .first()
            .is_some_and(|part| matches!(part, ContentPart::Text(text) if text == RESET_NOTICE))
}

/// `request` with the plan of its op, or `None` when it stays as it is.
///
/// A request that does not offer `update_plan` stays. A save turn gets the
/// hint to keep the plan in the notes. Another request gets the plan block
/// once its op called a tool, when `ops` covers the op.
#[must_use]
pub fn planned(request: &ChatRequest, ops: PlanOps) -> Option<ChatRequest> {
    if !request
        .tools
        .iter()
        .any(|tool| tool.name == UPDATE_PLAN_TOOL)
    {
        return None;
    }
    let op = read_op(&request.messages);
    if request.messages.last().is_some_and(is_notice) {
        let plan = op.plan?;
        let mut copy = request.clone();
        if let Some(notice) = copy.messages.last_mut() {
            notice
                .content
                .push(ContentPart::Text(op_plan::save_hint(&plan)));
        }
        return Some(copy);
    }
    let covered = match ops {
        PlanOps::All => true,
        PlanOps::Project => op.tick || op.project,
    };
    if !op.called || !covered {
        return None;
    }
    let mut copy = request.clone();
    copy.messages.push(ChatMessage::text(
        ChatRole::User,
        op_plan::block(op.plan.as_ref()),
    ));
    Some(copy)
}

/// `model` with the plan of each op at the tail of its requests.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, ops: PlanOps) -> Arc<dyn AgentModel> {
    Arc::new(Planned { inner: model, ops })
}

/// A model that shows the plan of the op.
#[derive(Debug)]
struct Planned {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// Which ops show the plan.
    ops: PlanOps,
}

impl AgentModel for Planned {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match planned(request, self.ops) {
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
            match planned(request, self.ops) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;
