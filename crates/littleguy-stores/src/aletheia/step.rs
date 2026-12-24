//! The name of the step that a failed open or move stopped at (issue #493).
//!
//! The plugin gives each storage failure one fixed text, so no property
//! value leaks. That text does not say which call failed. So the open and
//! the move name their own step. A step holds places and counts only. It
//! never holds a scope, a key or a text of the owner.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::AgentError;

use super::OpenError;

/// One step of the move of `memory.db`. Each number is the place of a row
/// in its table, from 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum MoveStep {
    /// Before the first row.
    #[default]
    Start,
    /// The edit key at this place.
    EditKey(usize),
    /// The facts of the scope at this place.
    Facts(usize),
    /// The blocks of the scope at this place, in name order.
    Blocks(usize),
    /// The episode log at this place.
    Log(usize),
    /// The mark that the background pass links the entities.
    #[cfg(feature = "entity-graph")]
    Mentions,
    /// The clear record at this place.
    Clear(usize),
    /// The mark that the move ran.
    Mark,
    /// The commit of every row.
    Commit,
}

impl fmt::Display for MoveStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start => f.write_str("the start"),
            Self::EditKey(n) => write!(f, "edit key {n}"),
            Self::Facts(n) => write!(f, "the facts of scope {n}"),
            Self::Blocks(n) => write!(f, "the blocks of scope {n}"),
            Self::Log(n) => write!(f, "episode log {n}"),
            #[cfg(feature = "entity-graph")]
            Self::Mentions => f.write_str("the mark of the mentions"),
            Self::Clear(n) => write!(f, "clear record {n}"),
            Self::Mark => f.write_str("the mark that the move ran"),
            Self::Commit => f.write_str("the commit"),
        }
    }
}

/// The step that a write is at. The transaction runs on another thread, so
/// the caller and the transaction share it.
#[derive(Debug, Clone, Default)]
pub(super) struct At(Arc<Mutex<MoveStep>>);

impl At {
    /// Records that the write is at `step` now.
    pub(super) fn set(&self, step: MoveStep) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = step;
    }

    /// The last step that the write recorded.
    pub(super) fn get(&self) -> MoveStep {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `error` with `place` in front of its text, and with the same kind.
pub(super) fn stopped(place: impl fmt::Display, error: &AgentError) -> AgentError {
    AgentError::new(error.kind(), format!("{place}: {}", error.message()))
}

/// Names the step of the open that `result` failed at. A directory of other
/// dimensions keeps its error, because the open handles it.
pub(super) fn named<T, E: Into<OpenError>>(
    step: &'static str,
    result: Result<T, E>,
) -> Result<T, OpenError> {
    result.map_err(|error| match error.into() {
        error @ OpenError::Dimensions { .. } => error,
        error => OpenError::Step {
            step,
            error: Box::new(error),
        },
    })
}
