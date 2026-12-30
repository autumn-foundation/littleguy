//! `wake` books a wake or cancels one (ADR 0023), and takes back its own
//! write (ADR `a-booked-wake-takes-back-its-own-write`).
//!
//! Each call that lands returns an undo token. Its target is
//! `wake:<id>`. The token holds no text of the wake.
//!
//! - The undo of a booking cancels the wake, unless a tick ran after it.
//! - The undo of a cancel makes the wake wait again at its time, inside the
//!   bounds of the store.
//!
//! The store reads and writes in one transaction, and
//! [`littleguy_core::wake_undo`] picks the step. The daemon plans again
//! after each write, so the engine timer follows an undo too.
//!
//! The class is `Residue`, never `Clean`: no fence keeps a late forward
//! out. A refusal is `ErrorKind::Refused`, because it changed nothing. Any
//! other kind reads as an unknown outcome, and holds the next `wake` call.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::reversibility::{
    CompensationStatus, Executed, Inverse, Reversibility, UndoToken,
};
use autumn_harvest_agent::{AgentError, ErrorKind, Tool, ToolContext, ToolEffect};
use jiff::Timestamp;
use littleguy_core::wake_undo::Step;
use littleguy_core::{call_key, tool_args};
use littleguy_stores::SqliteStores;
use littleguy_stores::wakes::Cancel;
use serde_json::{Value, json};

use crate::plans::{WakeLinks, as_refusal, executed};

/// The prefix of the target of a wake.
const TARGET: &str = "wake:";

/// The longest wait that `wake` books, in minutes.
const MAX_WAKE_MINUTES: i64 = littleguy_stores::wakes::MAX_AHEAD_MS / 60_000;

/// What the model reads about `wake`.
const DESCRIPTION: &str = "Book a wake, or cancel one. action=book: you wake on your own \
    `in_minutes` later and look at something again, for example a deploy, a reply or a page. \
    Say what to look at in `about`. The wake shows in list_plans, and it runs read-only, as a \
    heartbeat does. action=cancel: cancel the wake `wake` that you no longer need. A due wake \
    does not cancel.";

/// A refusal of a call that changed nothing.
fn refused(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Refused, message)
}

/// An epoch millisecond as RFC 3339, in UTC.
fn time(ms: i64) -> Value {
    crate::stamp::from_millis(ms).map_or(Value::Null, |at| json!(crate::stamp::rfc3339(at)))
}

/// Why `cancel` cancelled nothing, or `None` when it cancelled the wake.
const fn kept_reason(cancel: Cancel) -> Option<&'static str> {
    match cancel {
        Cancel::Cancelled => None,
        Cancel::Due => Some("the wake is due, so it runs now or next"),
        Cancel::Ran => Some("the wake ran already"),
        Cancel::Before => Some("the wake was cancelled before"),
        Cancel::Unknown => Some("there is no wake with this id"),
    }
}

/// What one call did: its answer, its wake, and how to take it back.
struct Done {
    answer: Value,
    wake: i64,
    inverse: Inverse,
}

/// The `wake` tool over `stores`.
pub fn tool(stores: &Arc<SqliteStores>, links: &WakeLinks) -> Arc<dyn Tool> {
    Arc::new(WakeTool {
        stores: Arc::clone(stores),
        links: links.clone(),
    })
}

/// The `wake` tool: it books and cancels wakes, and takes back its own
/// write.
#[derive(Debug)]
struct WakeTool {
    stores: Arc<SqliteStores>,
    links: WakeLinks,
}

impl WakeTool {
    /// Tells the daemon to plan its wakes again.
    fn changed(&self) {
        self.links.changed.store(true, Ordering::SeqCst);
    }

    fn run(&self, input: &Value, ctx: &ToolContext) -> Result<Done, AgentError> {
        match tool_args::text(input, "action").map_err(refused)? {
            "book" => self.book(input, &call_key(ctx)),
            "cancel" => self.cancel(input, &call_key(ctx)),
            other => Err(refused(format!(
                "there is no action `{other}`. Use one of: book, cancel"
            ))),
        }
    }

    fn book(&self, input: &Value, key: &str) -> Result<Done, AgentError> {
        // A retried call answers with the wake that it booked. A new clock
        // would give a later time.
        let (wake, at) = if let Some(booked) = self.stores.wake_by_key(key)? {
            booked
        } else {
            let minutes = tool_args::whole(&input["in_minutes"])
                .ok_or_else(|| refused("`in_minutes` must be a whole number"))?;
            let about = tool_args::text(input, "about").map_err(refused)?;
            let now = Timestamp::now().as_millisecond();
            let at = now.saturating_add(minutes.saturating_mul(60_000));
            let wake = self
                .stores
                .add_wake(key, at, about, now)
                .map_err(as_refusal)?;
            self.changed();
            (wake, at)
        };
        Ok(Done {
            answer: json!({"wake": wake, "at": time(at)}),
            wake,
            inverse: Inverse::Discard,
        })
    }

    fn cancel(&self, input: &Value, key: &str) -> Result<Done, AgentError> {
        let wake = tool_args::whole(&input["wake"])
            .ok_or_else(|| refused("`wake` must be a whole number"))?;
        let now = Timestamp::now().as_millisecond();
        let cancel = self.stores.cancel_wake_for(key, wake, now)?;
        self.changed();
        let cancelled = cancel == Cancel::Cancelled;
        let mut answer = json!({"wake": wake, "cancelled": cancelled});
        if let Some(why) = kept_reason(cancel) {
            answer["reason"] = json!(why);
        }
        Ok(Done {
            answer,
            wake,
            inverse: Inverse::Native {
                data: json!({"cancelled": cancelled}),
            },
        })
    }

    /// The undo of the call that `token` names.
    fn undo(&self, token: &UndoToken) -> Result<CompensationStatus, AgentError> {
        let Some(wake) = token
            .target()
            .as_str()
            .strip_prefix(TARGET)
            .and_then(|id| id.parse::<i64>().ok())
        else {
            return Ok(CompensationStatus::Unsupported);
        };
        let step = match token.inverse() {
            Inverse::Discard => self.stores.undo_booking(token.key(), wake)?,
            // A cancel that found no wake to cancel changed nothing.
            Inverse::Native { data } if data["cancelled"] == false => Step::AlreadyRestored,
            Inverse::Native { data } if data["cancelled"] == true => {
                self.stores.undo_cancel(token.key(), wake)?
            }
            _ => return Ok(CompensationStatus::Unsupported),
        };
        Ok(match step {
            Step::Apply => {
                self.changed();
                CompensationStatus::Restored
            }
            Step::AlreadyRestored => CompensationStatus::AlreadyRestored,
            Step::Conflict => CompensationStatus::Conflict,
        })
    }
}

impl Tool for WakeTool {
    fn name(&self) -> &'static str {
        "wake"
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["book", "cancel"]},
                "in_minutes": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_WAKE_MINUTES,
                    "description": "For book: how long to wait.",
                },
                "about": {"type": "string", "description": "For book: what to look at, and why."},
                "wake": {"type": "integer", "description": "For cancel: the id of the wake."},
            },
            "required": ["action"],
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        let done = self.run(&input, ctx).map(|done| done.answer);
        Box::pin(std::future::ready(done))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Internal
    }

    /// The store keys each write by the call key, so a call that a restart
    /// starts again lands once (issue #474).
    fn idempotent(&self) -> bool {
        true
    }

    fn reversibility(&self) -> Reversibility {
        Reversibility::Residue
    }

    fn compensates(&self) -> bool {
        true
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let done = self.run(&input, ctx).map(|done| {
            let target = format!("{TARGET}{}", done.wake);
            executed(done.answer, target, done.inverse, ctx)
        });
        Box::pin(std::future::ready(done))
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(std::future::ready(self.undo(token)))
    }
}

#[cfg(test)]
mod tests;
