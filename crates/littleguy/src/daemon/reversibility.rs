//! The owner reads the reversibility counters of the assistant (ADR
//! `write-reversibility-in-shadow`).
//!
//! The engine keeps the counters in the state of the assistant, across
//! ops and continue-as-new. The read changes nothing.

use autumn_harvest_agent::AgentState;
use littleguy_core::{Config, ReversibilityMode};

use crate::protocol::Response;

/// The mode of `config` and the counters of `state`, for the owner.
pub(super) fn answer(config: &Config, state: Option<&AgentState>) -> Response {
    let mode = config
        .reversibility
        .map_or(ReversibilityMode::Off, |section| section.mode);
    Response::Reversibility {
        mode: String::from(mode.word()),
        counters: state.and_then(|state| state.reversibility.clone()),
    }
}
