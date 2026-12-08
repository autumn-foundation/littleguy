//! The recall window kernel (ADR 0047, amended 2026-12-08): which nodes a
//! search keeps by time.
//!
//! `fits` mirrors `littleguy-core/src/recall_window.rs`. The body between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

use crate::as_of::{held, holds};

verus! {

/// The time that a search looks at.
#[derive(Clone, Copy)]
pub enum Window {
    /// Every time: the current nodes and the ended nodes.
    Ever,
    /// Now: only the current nodes.
    Now,
    /// One past time, in epoch milliseconds.
    Then(i64),
}

// mirror: crates/littleguy-core/src/recall_window.rs fits
pub fn fits(window: Window, at_ms: i64, undated: bool, ended_ms: Option<i64>) -> (r: bool)
    ensures
        // A search with no time keeps each node, the ended ones too.
        window is Ever ==> r,
        // A search of now keeps exactly the nodes that did not end.
        window is Now ==> (r <==> ended_ms is None),
        // A search of a past time keeps exactly the nodes that the memory
        // held then, by the as-of rule.
        window matches Window::Then(then) ==> (r <==> holds(then, at_ms, undated, ended_ms)),
        // So a search of now never keeps an ended node.
        window is Now && ended_ms is Some ==> !r,
{
    // mirror-begin fits
    match window {
        Window::Ever => true,
        Window::Now => ended_ms.is_none(),
        Window::Then(then) => held(then, at_ms, undated, ended_ms),
    }
    // mirror-end fits
}

} // verus!
