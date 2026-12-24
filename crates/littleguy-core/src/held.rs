//! The hold kernel of a memory write (ADR `outside-text-is-held-apart`):
//! whether a write to a memory block goes in, goes in with a tag, or waits
//! for the owner.
//!
//! A write waits only when its block is guarded and the write carries the
//! outside mark. Under [`OutsidePolicy::Hold`], each such write waits.
//! Under [`OutsidePolicy::Tag`], an add goes in with a tag. So does a fact
//! of the nightly pass that takes the place of a fact of its key. A replace
//! or a remove of an entry with no tag waits, so a page never ends a true
//! entry.
//!
//! `formal/verus/src/held.rs` proves the kernel. Each body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

use crate::OutsidePolicy;

/// The tag of an entry from outside text, under [`OutsidePolicy::Tag`].
pub const OUTSIDE_TAG: &str = "[outside]";

/// The blocks that outside text never writes alone.
pub const GUARDED_BLOCKS: [&str; 2] = ["memory", "user"];

/// The kind of a memory edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// A new entry.
    Add,
    /// A new text in place of an entry.
    Replace,
    /// An entry taken out.
    Remove,
    /// A fact of the nightly pass that takes the place of a fact of its key,
    /// or restates it. The fact keeps its episodes, so the owner can trace
    /// it. Under tag it goes in with the tag.
    Supersede,
}

/// What a write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The write goes into the block as it came.
    Write,
    /// The write goes into the block, with the outside tag on its text.
    Tag,
    /// The write waits for the owner.
    Hold,
}

/// What a write does under `policy`.
///
/// `guarded` says that its block is one of [`GUARDED_BLOCKS`]. `marked` says that it came from outside text.
/// `old_tagged` says that the entry that a replace or a remove changes
/// holds the outside tag.
#[must_use]
pub const fn choose(
    policy: OutsidePolicy,
    guarded: bool,
    marked: bool,
    edit: Edit,
    old_tagged: bool,
) -> Choice {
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

/// Whether `block` is one of [`GUARDED_BLOCKS`].
#[must_use]
pub fn guarded(block: &str) -> bool {
    GUARDED_BLOCKS.contains(&block)
}

/// Whether `entry` holds the outside tag.
#[must_use]
pub fn tagged(entry: &str) -> bool {
    let head = crate::conflict::episodes_at(entry).map_or(entry, |at| &entry[..at]);
    head.ends_with(OUTSIDE_TAG)
}

/// `entry` with the outside tag.
///
/// In a fact of consolidation, the tag goes
/// before ` [episodes: ...]`, so the entry still ends with `]` and stays a
/// fact (`fact_key::is_fact`). Another entry takes the tag at its end.
/// Text after an episode list makes the list text, so the tag goes last. An
/// entry that holds the tag already stays as it is.
#[must_use]
pub fn with_tag(entry: &str) -> String {
    if tagged(entry) {
        return entry.to_owned();
    }
    crate::conflict::episodes_at(entry).map_or_else(
        || format!("{entry} {OUTSIDE_TAG}"),
        |at| format!("{} {OUTSIDE_TAG}{}", &entry[..at], &entry[at..]),
    )
}

/// Whether the held texts `a` and `b` say the same.
///
/// The date, the outside tag and the episode list do not count, since each
/// nightly pass can write them anew for one change. Any other difference
/// counts, letter case included, so the owner decides on each of the two.
#[must_use]
pub fn same_text(a: &str, b: &str) -> bool {
    fn body(entry: &str) -> &str {
        let (text, _, _) = crate::conflict::split(entry.trim());
        text[..text.len() - crate::conflict::date_len(text)].trim()
    }
    body(a) == body(b)
}

#[cfg(test)]
mod tests;
