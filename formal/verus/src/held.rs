//! The hold kernel of a memory write (ADR `outside-text-is-held-apart`).
//!
//! Each function mirrors `littleguy-core/src/held.rs`. The bodies between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What a memory write from outside text does.
#[derive(PartialEq, Eq)]
pub enum OutsidePolicy {
    Hold,
    Tag,
    Off,
}

/// The kind of a memory edit.
#[derive(PartialEq, Eq)]
pub enum Edit {
    Add,
    Replace,
    Remove,
    Supersede,
}

/// What a write does.
#[derive(PartialEq, Eq)]
pub enum Choice {
    Write,
    Tag,
    Hold,
}

// mirror: crates/littleguy-core/src/held.rs choose
pub fn choose(
    policy: OutsidePolicy,
    guarded: bool,
    marked: bool,
    edit: Edit,
    old_tagged: bool,
) -> (r: Choice)
    ensures
        // A clean write, or a write to another block, always goes in.
        !guarded || !marked ==> r == Choice::Write,
        // A hold comes only from a marked write to a guarded block.
        r == Choice::Hold ==> guarded && marked,
        // Under hold, each marked write to a guarded block waits.
        guarded && marked && policy == OutsidePolicy::Hold ==> r == Choice::Hold,
        // Under tag, a page never replaces or removes an entry with no tag.
        guarded && marked && policy == OutsidePolicy::Tag && !old_tagged
            && (edit == Edit::Replace || edit == Edit::Remove) ==> r == Choice::Hold,
        // Under tag, a fact of the pass goes in with the tag.
        guarded && marked && policy == OutsidePolicy::Tag && edit == Edit::Supersede
            ==> r == Choice::Tag,
        // Under off, each write goes in as before.
        policy == OutsidePolicy::Off ==> r == Choice::Write,
{
    // mirror-begin choose
    if !guarded || !marked {
        Choice::Write
    } else {
        match policy {
            OutsidePolicy::Off => Choice::Write,
            OutsidePolicy::Hold => Choice::Hold,
            OutsidePolicy::Tag => match edit {
                Edit::Add | Edit::Supersede => Choice::Tag,
                Edit::Replace => {
                    if old_tagged {
                        Choice::Tag
                    } else {
                        Choice::Hold
                    }
                }
                Edit::Remove => {
                    if old_tagged {
                        Choice::Write
                    } else {
                        Choice::Hold
                    }
                }
            },
        }
    }
    // mirror-end choose
}

} // verus!
