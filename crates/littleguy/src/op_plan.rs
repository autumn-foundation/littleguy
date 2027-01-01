//! The plan of an op (ADR `the-harness-fits-the-model`). Feature `op-plan`.
//!
//! arXiv 2609.20804 found that a plan tool keeps a weak model working past
//! its first look, and saves cost on a strong one. So an op keeps one plan:
//!
//! - The `update_plan` tool takes the whole plan. It changes nothing, so a
//!   tick may call it.
//! - A model wrapper shows the newest plan of the op in a user message at
//!   the tail of each request. Once the op called a tool and has no plan,
//!   the block asks for one in one line. An op that calls no tool sees no
//!   block.
//! - The block never enters the history of the engine. So the wrapper puts
//!   each earlier block back in front of the answer that followed it. Each
//!   request then starts with the exact bytes of the one before. The
//!   provider cache holds, and a signed Claude turn replays after the bytes
//!   that it was signed after.
//! - The save turn of a context reset asks the model to end its notes with
//!   the plan. After the reset, the wrapper reads it back from the notes.
//!
//! The wrapper keeps no state. Each block comes from the messages before
//! it, so a replay and a retry show the same blocks.

use std::sync::Arc;

use autumn_harvest_agent::context_reset::{RESET_NOTICE, RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
use autumn_harvest_agent::reversibility::{
    CompensationStatus, Executed, Inverse, Reversibility, TargetRef, UndoToken,
};
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, ErrorKind, TokenUsage, Tool, ToolContext, ToolEffect,
};
use littleguy_core::PlanOps;
use littleguy_core::call_key;
use littleguy_core::catalog::EXECUTE_TOOL;
use littleguy_core::op_plan::{self, MAX_PLAN_BYTES, Plan, UPDATE_PLAN_TOOL};
use serde_json::{Value, json};

use crate::window_cap::history_end;

/// The prefix of most project tool names (ADR `coding-in-a-project`).
const PROJECT_TOOL_PREFIX: &str = "project_";

/// Whether `name` is a project tool: a name with the project prefix, or
/// one of the project tools without it, such as `open_pr`.
fn is_project_tool(name: &str) -> bool {
    name.starts_with(PROJECT_TOOL_PREFIX)
        || name == littleguy_core::permissions::PR_TOOL
        || littleguy_core::permissions::PROJECT_TOOLS.contains(&name)
}

/// The `update_plan` tool.
#[must_use]
pub fn tool() -> Arc<dyn Tool> {
    Arc::new(UpdatePlan {
        description: format!(
            "Keep the plan of this task: give the whole plan each time, as a list of short \
             steps, each todo, doing or done, with at most one doing. Write one when a task \
             takes more than a few steps, and update it when a step ends or the plan \
             changes. Make this call in the same turn as the next tool call of the task, not \
             in a turn of its own. When the last step ends, answer: the plan needs no last \
             update. The plan shows at the end of each request. At most {MAX_PLAN_BYTES} \
             bytes."
        ),
    })
}

/// The `update_plan` tool. It changes nothing: the plan lives in the
/// arguments of the call.
///
/// Under `[reversibility] mode = "enforce"`, the engine reads a call with
/// no undo as a point of no return, a read too. The plan block asks for this
/// call after each step, so each update would end the undo of the steps
/// before it (issue #659). So the tool compensates, and its undo has nothing
/// to put back. The card of the owner lists no such step.
#[derive(Debug)]
struct UpdatePlan {
    description: String,
}

/// The answer to `input`, or why its plan does not read. A refusal is
/// `Refused`: any other kind reads as an unknown outcome under `enforce`,
/// and holds the next call.
fn accept(input: &Value) -> Result<Value, AgentError> {
    let plan = Plan::from_input(input)
        .map_err(|why| AgentError::new(ErrorKind::Refused, why.to_string()))?;
    Ok(json!({"ok": true, "steps": plan.steps().len()}))
}

impl Tool for UpdatePlan {
    fn name(&self) -> &'static str {
        UPDATE_PLAN_TOOL
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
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
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn idempotent(&self) -> bool {
        true
    }

    fn reversibility(&self) -> Reversibility {
        Reversibility::Clean
    }

    fn compensates(&self) -> bool {
        true
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(accept(&input)))
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let done = accept(&input).map(|answer| {
            let Ok(target) = TargetRef::new(UPDATE_PLAN_TOOL) else {
                return Executed::new(answer);
            };
            let mut token =
                UndoToken::new(call_key(ctx), target, Inverse::Discard).with_idempotent_inverse();
            if let Some(until) = ctx.undo_deadline {
                token = token.with_valid_until(until);
            }
            Executed::new(answer).with_undo(token)
        });
        Box::pin(std::future::ready(done))
    }

    fn compensate<'a>(
        &'a self,
        _token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(std::future::ready(Ok(CompensationStatus::Restored)))
    }
}

/// What the wrapper knows of the op so far.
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

impl Op {
    /// The op that `opening` opens.
    fn opened_by(opening: &ChatMessage) -> Self {
        Self {
            tick: first_text(opening).is_some_and(crate::wake::is_tick),
            ..Self::default()
        }
    }

    /// Learns the calls of `message`.
    fn see(&mut self, message: &ChatMessage) {
        for part in &message.content {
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
                    .and_then(Value::as_str)
                    .and_then(Plan::from_notes)
                {
                    self.plan = Some(plan);
                }
                continue;
            }
            // The tool catalog sends a call of a tool behind it as
            // `execute_tool`, with the name of the tool in its arguments.
            // The model can wrap a call twice, and the catalog runs it.
            let (mut name, mut arguments) = (name.as_str(), arguments);
            for _ in 0..2 {
                if name == EXECUTE_TOOL {
                    name = arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(name);
                    arguments = arguments.get("arguments").unwrap_or(arguments);
                }
            }
            self.called = true;
            self.project |= is_project_tool(name);
            if name == UPDATE_PLAN_TOOL
                && let Ok(plan) = Plan::from_input(arguments)
            {
                self.plan = Some(plan);
            }
        }
    }

    /// Whether the next answer gets a block: `ops` covers the op, and the
    /// op called a tool.
    const fn shows(&self, ops: PlanOps) -> bool {
        let covered = match ops {
            PlanOps::All => true,
            PlanOps::Project => self.tick || self.project,
        };
        self.called && covered
    }
}

/// The bytes that the blocks and the save hint of one request spend.
///
/// The engine does not count them against its cap. So they stop at
/// `budget`, and the daemon gives the engine a cap smaller by that budget.
/// The blocks leave [`op_plan::SAVE_HINT_ROOM`] free. So the hint fits
/// after the blocks of a long op when the budget holds that room (issue
/// 326). Each block takes from
/// the same room in each request, so the earlier blocks stay the same. A
/// plan that a block showed in full shows again in one short line until it
/// changes.
#[derive(Debug)]
struct Spend {
    /// The bytes that the blocks and the hint of one request may take.
    budget: u64,
    /// The bytes that the blocks took so far.
    spent: u64,
    /// The plan that the last full block showed.
    shown: Option<Plan>,
}

impl Spend {
    /// A request with `budget` bytes for its blocks and its save hint.
    const fn new(budget: u64) -> Self {
        Self {
            budget,
            spent: 0,
            shown: None,
        }
    }

    /// Takes `text` when it fits: a save hint (`hint`) in the budget, a
    /// block in the block room of the budget.
    fn take(&mut self, text: String, hint: bool) -> Option<String> {
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        self.spent = op_plan::take(self.spent, len, self.budget, hint)?;
        Some(text)
    }

    /// Takes the save hint of `plan`.
    fn hint(&mut self, plan: &Plan) -> Option<String> {
        self.take(op_plan::save_hint(plan), true)
    }

    /// The block that goes before the next answer of `op`, or `None` when
    /// `ops` does not cover the op or the budget has no room.
    fn block(&mut self, op: &Op, ops: PlanOps) -> Option<ChatMessage> {
        if !op.shows(ops) {
            return None;
        }
        let full = op.plan.is_none() || self.shown != op.plan;
        let text = match &op.plan {
            Some(plan) if !full => op_plan::unchanged(plan),
            plan => op_plan::block(plan.as_ref()),
        };
        let text = self.take(text, false)?;
        if full {
            self.shown.clone_from(&op.plan);
        }
        Some(ChatMessage::text(ChatRole::User, text))
    }
}

/// The index of the message that opens the current op: the first user
/// message after the end of the history.
fn opening(messages: &[ChatMessage]) -> Option<usize> {
    let start = history_end(messages);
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

/// Whether `message` is the save turn notice of the engine.
fn is_notice(message: &ChatMessage) -> bool {
    message.role == ChatRole::User
        && message
            .content
            .first()
            .is_some_and(|part| matches!(part, ContentPart::Text(text) if text == RESET_NOTICE))
}

/// Whether `message` is the restored notes call of a context reset. The
/// engine writes it, so no request came before it.
fn is_restored(message: &ChatMessage) -> bool {
    message
        .content
        .iter()
        .any(|part| matches!(part, ContentPart::ToolCall { id, .. } if id == RESTORED_CALL_ID))
}

/// `request` with the plan blocks of its op, or `None` when it stays as it
/// is.
///
/// A request that does not offer `update_plan` stays. In the current op,
/// each answer after the first tool call gets the block that its request
/// ended with, built from the messages before it. Each save turn notice
/// gets the hint to keep the plan in the notes. The request then ends with
/// the block of the next answer, unless it ends with a notice. The blocks
/// and hints of one request take at most `budget` bytes, and the blocks
/// leave [`op_plan::SAVE_HINT_ROOM`] of it to the hint.
#[must_use]
pub fn planned(request: &ChatRequest, ops: PlanOps, budget: u64) -> Option<ChatRequest> {
    if !request
        .tools
        .iter()
        .any(|tool| tool.name == UPDATE_PLAN_TOOL)
    {
        return None;
    }
    let start = opening(&request.messages)?;
    let mut op = Op::opened_by(&request.messages[start]);
    let mut spend = Spend::new(budget);
    let mut messages = Vec::with_capacity(request.messages.len() + 8);
    messages.extend_from_slice(&request.messages[..start]);
    let mut changed = false;
    for message in &request.messages[start..] {
        let mut message = message.clone();
        if message.role == ChatRole::Assistant
            && !is_restored(&message)
            && let Some(block) = spend.block(&op, ops)
        {
            messages.push(block);
            changed = true;
        }
        if is_notice(&message)
            && let Some(hint) = op.plan.as_ref().and_then(|plan| spend.hint(plan))
        {
            message.content.push(ContentPart::Text(hint));
            changed = true;
        }
        op.see(&message);
        messages.push(message);
    }
    if !request.messages.last().is_some_and(is_notice)
        && let Some(block) = spend.block(&op, ops)
    {
        messages.push(block);
        changed = true;
    }
    changed.then(|| crate::request_parts::with_messages(request, messages))
}

/// `model` with the plan of each op at the tail of its requests.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, ops: PlanOps, budget: u64) -> Arc<dyn AgentModel> {
    Arc::new(Planned {
        inner: model,
        ops,
        budget,
    })
}

/// A model that shows the plan of the op.
#[derive(Debug)]
struct Planned {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// Which ops show the plan.
    ops: PlanOps,
    /// The bytes that the blocks of one request may take.
    budget: u64,
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Planned {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match planned(request, self.ops, self.budget) {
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
            match planned(request, self.ops, self.budget) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;
