//! The recovery kernel of a move of the memory to new embeddings: no step
//! loses the last whole copy of the memory.
//!
//! `step`, `may_switch` and `same_from` mirror
//! `littleguy-core/src/reembed.rs`. The bodies between the mirror markers
//! must match the Rust source token for token.
//!
//! The model: the memory directory is always whole. The copy (`next`) is
//! whole only after its check, in the phase `Ready`. The backup is the old
//! memory directory, so it is whole once the switch renamed it. `after`
//! is the disk once a step ran.

use vstd::prelude::*;

verus! {

/// The phase that the journal records.
#[derive(Clone, Copy)]
pub enum Phase {
    /// The copy is being made.
    Copying,
    /// The copy is whole, and its old vectors are coming off. The name
    /// stays, because journals on disk carry it.
    Embedding,
    /// The copy passed its check.
    Ready,
    /// The switch is done.
    Done,
}

/// What a start sees on disk.
#[derive(Clone, Copy)]
pub struct Seen {
    pub phase: Phase,
    pub main: bool,
    pub next: bool,
    pub backup: bool,
    pub wanted: bool,
}

/// The one action that comes next.
#[derive(Clone, Copy)]
pub enum Step {
    Discard,
    Forget,
    Copy,
    Embed,
    Retire,
    Promote,
    Finish,
    Open,
    Stuck,
}

/// The table of `step`.
pub open spec fn table(s: Seen) -> Step {
    match s.phase {
        Phase::Done => Step::Open,
        Phase::Copying => if !s.main {
            Step::Stuck
        } else if !s.wanted {
            if s.next { Step::Discard } else { Step::Forget }
        } else {
            Step::Copy
        },
        Phase::Embedding => if !s.main {
            Step::Stuck
        } else if !s.wanted {
            if s.next { Step::Discard } else { Step::Forget }
        } else if s.next {
            Step::Embed
        } else {
            Step::Copy
        },
        Phase::Ready => if s.main && s.next && !s.backup {
            Step::Retire
        } else if !s.main && s.next && s.backup {
            Step::Promote
        } else if s.main && !s.next && s.backup {
            Step::Finish
        } else {
            Step::Stuck
        },
    }
}

/// The disk after step `r` ran on `s`. A copy, a pass over the vectors and a
/// check never touch the memory directory. A discard removes the copy
/// only. A retire and a promote are renames.
pub open spec fn after(s: Seen, r: Step) -> Seen {
    match r {
        Step::Discard => Seen { next: false, phase: Phase::Done, ..s },
        Step::Forget => Seen { phase: Phase::Done, ..s },
        Step::Copy => Seen { next: true, phase: Phase::Embedding, ..s },
        Step::Embed => Seen { phase: Phase::Ready, ..s },
        Step::Retire => Seen { main: false, backup: true, ..s },
        Step::Promote => Seen { main: true, next: false, ..s },
        Step::Finish => Seen { phase: Phase::Done, ..s },
        Step::Open => s,
        Step::Stuck => s,
    }
}

/// A whole copy of the memory exists.
pub open spec fn whole(s: Seen) -> bool {
    s.main || (s.phase == Phase::Ready && (s.next || s.backup))
}

/// Before the check: the phases in which the copy can be partial.
pub open spec fn unchecked(s: Seen) -> bool {
    s.phase == Phase::Copying || s.phase == Phase::Embedding
}

// mirror: crates/littleguy-core/src/reembed.rs step
pub fn step(seen: Seen) -> (r: Step)
    ensures
        r == table(seen),
        // No step loses the last whole copy of the memory.
        whole(seen) && r != Step::Stuck ==> whole(after(seen, r)),
        // Before the check, no step renames or removes the memory.
        unchecked(seen) ==> (r != Step::Retire && r != Step::Promote),
        // A discard drops only a copy that never passed its check, while
        // the memory directory exists.
        r == Step::Discard ==> (unchecked(seen) && seen.main && seen.next),
        // After the check, the move only goes forward: no step removes
        // a directory.
        seen.phase == Phase::Ready ==> (r != Step::Discard && r != Step::Copy
            && r != Step::Forget),
        // A start opens the memory only once no move is in flight.
        r == Step::Open ==> seen.phase == Phase::Done,
{
    let phase = seen.phase;
    let main = seen.main;
    let next = seen.next;
    let backup = seen.backup;
    let wanted = seen.wanted;
    // mirror-begin step
    match phase {
        Phase::Done => Step::Open,
        Phase::Copying => {
            if !main {
                Step::Stuck
            } else if !wanted {
                if next { Step::Discard } else { Step::Forget }
            } else {
                Step::Copy
            }
        }
        Phase::Embedding => {
            if !main {
                Step::Stuck
            } else if !wanted {
                if next { Step::Discard } else { Step::Forget }
            } else if next {
                Step::Embed
            } else {
                Step::Copy
            }
        }
        Phase::Ready => {
            if main && next && !backup {
                Step::Retire
            } else if !main && next && backup {
                Step::Promote
            } else if main && !next && backup {
                Step::Finish
            } else {
                Step::Stuck
            }
        }
    }
    // mirror-end step
}

/// The switch from a checked copy ends in three steps, with the new
/// memory in place and the old one kept as the backup.
pub proof fn lemma_the_switch_ends(s: Seen)
    requires
        s.phase == Phase::Ready,
        s.main && s.next && !s.backup,
    ensures
        table(s) == Step::Retire,
        table(after(s, Step::Retire)) == Step::Promote,
        table(after(after(s, Step::Retire), Step::Promote)) == Step::Finish,
        table(after(after(after(s, Step::Retire), Step::Promote), Step::Finish)) == Step::Open,
        after(after(after(s, Step::Retire), Step::Promote), Step::Finish).main,
        after(after(after(s, Step::Retire), Step::Promote), Step::Finish).backup,
        !after(after(after(s, Step::Retire), Step::Promote), Step::Finish).next,
{
}

/// The pairs from `i` on are equal.
pub open spec fn same_spec(source: Seq<(u64, u64)>, copy: Seq<(u64, u64)>, i: int) -> bool {
    forall|k: int| i <= k < source.len() ==> #[trigger] source[k] == copy[k]
}

// mirror: crates/littleguy-core/src/reembed.rs may_switch
pub fn may_switch(source: &[(u64, u64)], copy: &[(u64, u64)], stale_vectors: u64) -> (r: bool)
    ensures
        // The copy becomes the memory only when every label keeps its
        // count and its digest, and no vector has the old length.
        r <==> (stale_vectors == 0 && source@ == copy@),
{
    proof {
        if source@.len() == copy@.len() && same_spec(source@, copy@, 0) {
            assert(source@ =~= copy@);
        }
    }
    // mirror-begin may_switch
    stale_vectors == 0 && source.len() == copy.len() && same_from(source, copy, 0)
    // mirror-end may_switch
}

// mirror: crates/littleguy-core/src/reembed.rs same_from
fn same_from(source: &[(u64, u64)], copy: &[(u64, u64)], i: usize) -> (r: bool)
    requires
        source@.len() == copy@.len(),
    ensures
        r <==> same_spec(source@, copy@, i as int),
    decreases source@.len() - i,
{
    proof {
        if i < source@.len() {
            assert(same_spec(source@, copy@, i as int) <==> (source@[i as int] == copy@[i as int]
                && same_spec(source@, copy@, i + 1)));
        }
    }
    // mirror-begin same_from
    i >= source.len()
        || (source[i].0 == copy[i].0 && source[i].1 == copy[i].1 && same_from(source, copy, i + 1))
    // mirror-end same_from
}

} // verus!
