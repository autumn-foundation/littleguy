//! The tool calls of an op, live, for an editor (ADR
//! `the-assistant-in-an-editor`).
//!
//! The engine streams model text only. An editor also shows each tool call
//! as it starts and ends. So a wrapper around each tool sends a
//! [`ToolPiece`] to the live taps before and after the call. The taps give
//! it only to a reader that asked for tool pieces, and only for the op of
//! the message that it watches. Nothing here is durable.
//!
//! When the owner stops the op in the editor, each later call fails here
//! without running.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, BoxFuture, ErrorKind, Tool, ToolContext, ToolEffect};

use crate::daemon::live::{Live, STOPPED};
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

impl Tool for Watched {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn input_schema(&self) -> serde_json::Value {
        self.inner.input_schema()
    }

    fn execute<'a>(
        &'a self,
        input: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<serde_json::Value, AgentError>> {
        Box::pin(async move {
            let run = ctx.run_id.as_str();
            let (name, effect) = (self.inner.name(), self.inner.effect());
            // A provider can use one call id again. The key of the call
            // names it once in the session, so an editor shows two calls.
            let call = littleguy_core::call_key(ctx);
            let mut start = piece(&call, name, effect, ToolPhase::Start);
            start.input = Some(cut(&input.to_string()));
            self.live.tool(run, start);
            // A stopped op runs no more tools. The model reads why.
            let result = if self.live.stopped(run) {
                Err(AgentError::new(ErrorKind::Tool, STOPPED))
            } else {
                self.inner.execute(input, ctx).await
            };
            let (phase, output) = match &result {
                Ok(value) => (ToolPhase::Done, shown(value)),
                Err(error) => (ToolPhase::Failed, error.to_string()),
            };
            let mut end = piece(&call, name, effect, phase);
            end.output = Some(cut(&output));
            self.live.tool(run, end);
            result
        })
    }

    fn effect(&self) -> ToolEffect {
        self.inner.effect()
    }

    fn labels(&self) -> &[String] {
        self.inner.labels()
    }

    fn interruptible(&self) -> bool {
        self.inner.interruptible()
    }

    fn uses_workspace(&self) -> bool {
        self.inner.uses_workspace()
    }
}

#[cfg(test)]
mod tests;
