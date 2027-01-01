//! The tool calls of an op, live, for an editor (ADR
//! `the-assistant-in-an-editor`) and for a chat page (ADR
//! `the-chat-says-what-it-does`).
//!
//! The engine streams model text only. An editor and a chat page also show
//! each tool call as it starts and ends. So a wrapper around each tool sends
//! a [`ToolPiece`] to the live taps before and after the call. The taps give
//! it only to a reader that asked for tool pieces, and only for the op of
//! the message that it watches. Nothing here is durable.
//!
//! The taps also know which call runs now, so the list of the side threads
//! says it (ADR `a-side-thread-says-what-it-does-now`).
//!
//! When the owner stops the op in the editor, each later call fails here
//! without running.

use std::sync::Arc;

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext, ToolEffect};
use littleguy_core::activity::activity;

use crate::daemon::live::Live;
use crate::protocol::{MAX_TOOL_PIECE_CHARS, ToolPhase, ToolPiece};

/// `text`, cut to [`MAX_TOOL_PIECE_CHARS`] characters, with a mark when it
/// was cut.
#[must_use]
pub fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_TOOL_PIECE_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The piece of a call of `tool` with `effect` in `phase`.
#[must_use]
pub fn piece(call: &str, tool: &str, effect: ToolEffect, phase: ToolPhase) -> ToolPiece {
    ToolPiece {
        call: call.to_owned(),
        tool: tool.to_owned(),
        effect: effect.as_str().to_owned(),
        phase,
        about: None,
        input: None,
        output: None,
    }
}

/// The text of a tool result: a string as it is, any other value as
/// compact JSON.
fn shown(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// A tool that sends a piece to the live taps when each call starts and
/// ends.
#[derive(Debug)]
pub struct Watched {
    inner: Arc<dyn Tool>,
    live: Arc<Live>,
}

impl Watched {
    /// `inner`, with each call sent to `live`.
    #[must_use]
    pub fn wrap(inner: Arc<dyn Tool>, live: &Arc<Live>) -> Arc<dyn Tool> {
        Arc::new(Self {
            inner,
            live: Arc::clone(live),
        })
    }
}

/// What a call asks for, as its start piece says it.
struct Asked {
    /// One short line for a person.
    about: String,
    /// The arguments as compact JSON.
    input: String,
}

impl Watched {
    /// What a call with `input` asks for.
    fn asked(&self, input: &serde_json::Value) -> Asked {
        Asked {
            about: activity(self.inner.name(), input),
            input: cut(&input.to_string()),
        }
    }

    /// `run`, with a piece sent to the live taps when it starts and ends.
    ///
    /// The start piece says what the call `asked`, and `shown` gives the text of
    /// the end piece. A `stoppable` call fails without running once the
    /// owner stops the op. An undo is not stoppable: the owner asks for it.
    fn watch<'a, T: Send + 'a>(
        &'a self,
        ctx: &'a ToolContext,
        asked: Option<Asked>,
        stoppable: bool,
        shown: fn(&T) -> String,
        run: impl FnOnce() -> BoxFuture<'a, Result<T, AgentError>> + Send + 'a,
    ) -> BoxFuture<'a, Result<T, AgentError>> {
        Box::pin(async move {
            let run_id = ctx.run_id.as_str();
            let (name, effect) = (self.inner.name(), self.inner.effect());
            // A provider can use one call id again. The call key adds the
            // run and the round, so an editor shows each call apart.
            let call = littleguy_core::call_key(ctx);
            #[cfg(feature = "thread-steps")]
            let _step = asked.as_ref().map(|asked| self.live.step(&asked.about));
            // An approved call runs before the next model call, so the call
            // itself says that the op works. An undo is not work of the op.
            if stoppable {
                self.live.works(run_id);
            }
            let mut start = piece(&call, name, effect, ToolPhase::Start);
            if let Some(asked) = asked {
                start.about = Some(asked.about);
                start.input = Some(asked.input);
            }
            self.live.tool(run_id, start);
            // A stopped op runs no more tools. The model reads why.
            let result = match self.live.refusal(run_id) {
                Some(why) if stoppable => Err(littleguy_core::refusal::refused(why)),
                _ => run().await,
            };
            let (phase, output) = match &result {
                Ok(value) => (ToolPhase::Done, shown(value)),
                Err(error) => (ToolPhase::Failed, error.to_string()),
            };
            let mut end = piece(&call, name, effect, phase);
            end.output = Some(cut(&output));
            self.live.tool(run_id, end);
            result
        })
    }
}

/// The text of a reconcile: the output of a call that landed, or the
/// outcome otherwise.
fn shown_reconciled(reconciled: &Reconciled) -> String {
    match reconciled {
        Reconciled::Landed { output, .. } => shown(output),
        other => format!("{other:?}"),
    }
}

impl Tool for Watched {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<serde_json::Value, AgentError>> {
        let asked = self.asked(&input);
        self.watch(ctx, Some(asked), true, shown, move || {
            self.inner.execute(input, ctx)
        })
    }

    fn execute_effect<'a>(
        &'a self,
        input: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let asked = self.asked(&input);
        self.watch(
            ctx,
            Some(asked),
            true,
            |done: &Executed| shown(&done.output),
            move || self.inner.execute_effect(input, ctx),
        )
    }

    fn reconcile<'a>(
        &'a self,
        input: serde_json::Value,
        capture: Option<&'a Classified>,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        let asked = self.asked(&input);
        self.watch(ctx, Some(asked), true, shown_reconciled, move || {
            self.inner.reconcile(input, capture, ctx)
        })
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.watch(
            ctx,
            None,
            false,
            |status: &CompensationStatus| format!("{status:?}"),
            move || self.inner.compensate(token, ctx),
        )
    }
}

#[cfg(all(test, feature = "acp"))]
mod tests;
