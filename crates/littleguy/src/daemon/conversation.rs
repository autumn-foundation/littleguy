//! One committed state of the assistant, decoded once (ADR
//! `a-page-decodes-the-conversation-once`).
//!
//! The state changes only when the engine records a new snapshot. An open
//! tab polls each minute, a chat page reads the state twice, and an op
//! reads it before and after its drive. The reader of the daemon keeps the
//! decoded state until the next snapshot, so these reads share one decode.
//! They share the thread too, which is a pure function of the transcript.

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use autumn_harvest_agent::AgentState;

use crate::unread::kept::Spine;

/// A committed state of the assistant, and its thread once a read asked
/// for it. Nothing changes it: a new snapshot makes a new conversation.
#[derive(Debug)]
pub(super) struct Conversation {
    state: AgentState,
    spine: OnceLock<Arc<Spine>>,
}

impl Conversation {
    /// The conversation at `state`.
    pub(super) const fn new(state: AgentState) -> Self {
        Self {
            state,
            spine: OnceLock::new(),
        }
    }

    /// The state that the engine committed.
    pub(super) const fn state(&self) -> &AgentState {
        &self.state
    }

    /// The thread of the conversation. The first call builds it.
    pub(super) fn spine(&self) -> &Arc<Spine> {
        self.spine
            .get_or_init(|| Arc::new(super::spine(&self.state.transcript)))
    }
}

impl Deref for Conversation {
    type Target = AgentState;

    fn deref(&self) -> &AgentState {
        &self.state
    }
}

/// The thread of `kept`. It is empty with no run.
pub(super) fn spine_of(kept: Option<&Arc<Conversation>>) -> Arc<Spine> {
    kept.map_or_else(Arc::default, |kept| Arc::clone(kept.spine()))
}
