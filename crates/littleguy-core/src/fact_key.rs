//! The key kernel of a memory fact: which fact a newer fact replaces (ADR
//! `a-newer-fact-replaces-the-older`).
//!
//! littleguy writes each fact of consolidation as
//! `<subject> | <relation> | <object> [episodes: <id>, ...]`. The subject
//! and the relation hold no `|`. Their text up to the second `|` is the key
//! of the fact. The memory keeps one current fact for each key. A newer
//! fact with the same key replaces the older one, and the AletheiaDB store
//! keeps the older one as history.
//!
//! Two keys are the same when their bytes match with ASCII letters folded to
//! lower case. So "Mark | lives in |" and "mark | Lives in |" are one key.
//!
//! `formal/verus/src/fact_key.rs` proves that [`key_len`] finds the key of
//! each entry of that shape, and of no other entry, and that [`same_key`]
//! holds exactly when two entries have the same key. Each body between the
//! mirror markers matches the proof.
//!
//! The kernel recurses once for each byte that it reads. [`same_fact`]
//! reads no entry longer than [`MAX_ENTRY`], so the stack stays small.

/// The longest entry that [`same_fact`] reads, in bytes. A fact of
/// consolidation holds three parts of at most 200 characters and a list of
/// episode ids: well below this.
pub const MAX_ENTRY: usize = 4_096;

/// The byte that ends the subject and the relation: `|`.
pub const BAR: u8 = 124;

/// The place of the first `|` in `p` at `i` or after it, or `p.len()` when
/// there is none. `i` is at most `p.len()`.
const fn bar_from(p: &[u8], i: usize) -> usize {
    // mirror-begin bar_from
    if i >= p.len() {
        p.len()
    } else if p[i] == 124 {
        i
    } else {
        bar_from(p, i + 1)
    }
    // mirror-end bar_from
}

/// The length of the key of the entry `p`: the place of its second `|`.
/// It is 0 when `p` is not a fact: the subject, the relation or the object
/// is empty, or a `|` is missing.
#[must_use]
pub const fn key_len(p: &[u8]) -> usize {
    // mirror-begin key_len
    let a = bar_from(p, 0);
    if a == 0 || a >= p.len() {
        0
    } else {
        let b = bar_from(p, a + 1);
        if b >= p.len() || b == a + 1 || b + 1 >= p.len() {
            0
        } else {
            b
        }
    }
    // mirror-end key_len
}

/// `b` with an ASCII capital letter folded to lower case.
const fn fold(b: u8) -> u8 {
    // mirror-begin fold
    if 65 <= b && b <= 90 { b + 32 } else { b }
    // mirror-end fold
}

/// Whether the bytes of `p` and `q` from `i` to `n` match with ASCII
/// letters folded. `n` is at most the length of each.
const fn same_from(p: &[u8], q: &[u8], i: usize, n: usize) -> bool {
    // mirror-begin same_from
    i >= n || (fold(p[i]) == fold(q[i]) && same_from(p, q, i + 1, n))
    // mirror-end same_from
}

/// Whether the entries `p` and `q` are facts with the same key.
#[must_use]
pub const fn same_key(p: &[u8], q: &[u8]) -> bool {
    // mirror-begin same_key
    let n = key_len(p);
    n != 0 && key_len(q) == n && same_from(p, q, 0, n)
    // mirror-end same_key
}

/// Whether the entry `entry` is a fact of consolidation in the keyed form:
/// it has a key, and it ends with its list of episodes.
#[must_use]
pub fn is_fact(entry: &str) -> bool {
    entry.len() <= MAX_ENTRY
        && entry.contains(" [episodes: ")
        && entry.ends_with(']')
        && key_len(entry.as_bytes()) != 0
}

/// Whether `old` and `new` are facts of consolidation with the same key, so
/// that `new` replaces `old`. An entry equal to `new` is no older fact.
#[must_use]
pub fn same_fact(old: &str, new: &str) -> bool {
    old != new && is_fact(old) && is_fact(new) && same_key(old.as_bytes(), new.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_fact_has_a_key_up_to_its_second_bar() {
        let entry = "mark | lives in | Rome [episodes: r1]";
        assert_eq!(key_len(entry.as_bytes()), "mark | lives in ".len());
        assert!(is_fact(entry));
        assert!(is_fact("a|b|c [episodes: e]"));
    }

    #[test]
    fn an_entry_of_another_shape_has_no_key() {
        for entry in [
            "",
            "mark likes tea [episodes: e1]",
            "| likes | tea",
            "mark || tea",
            "mark | likes |",
            "mark | likes",
            "|",
            "||",
            "a|b|",
        ] {
            assert_eq!(key_len(entry.as_bytes()), 0, "{entry:?}");
            assert!(!is_fact(entry), "{entry:?}");
        }
        assert!(
            !is_fact("mark | likes | tea"),
            "a fact of consolidation names its episodes"
        );
        assert!(!is_fact(&format!(
            "mark | likes | {} [episodes: e1]",
            "x".repeat(MAX_ENTRY)
        )));
    }

    #[test]
    fn a_newer_fact_replaces_only_the_same_subject_and_relation() {
        let old = "Mark | lives in | Paris [episodes: r1]";
        assert!(same_fact(old, "mark | Lives in | Rome [episodes: r9]"));
        assert!(same_fact(old, "Mark | lives in | Paris [episodes: r9]"));
        assert!(!same_fact(old, old), "an equal entry is no older fact");
        assert!(!same_fact(old, "Mark | works in | Paris [episodes: r9]"));
        assert!(!same_fact(old, "Ada | lives in | Paris [episodes: r9]"));
        assert!(!same_fact(old, "Mark | lives  in | Rome [episodes: r9]"));
        assert!(!same_fact("Mark lives in Paris [episodes: r1]", old));
        assert!(!same_fact(old, "Mark | lives in | Rome"));
    }

    /// The key as a model of the kernel: the text up to the second `|`,
    /// with each part not empty.
    fn model_key(entry: &str) -> Option<String> {
        let mut parts = entry.splitn(3, '|');
        let subject = parts.next()?;
        let relation = parts.next()?;
        let object = parts.next()?;
        (!subject.is_empty() && !relation.is_empty() && !object.is_empty())
            .then(|| format!("{subject}|{relation}").to_ascii_lowercase())
    }

    proptest! {
        #[test]
        fn the_kernel_matches_the_model(
            p in "[a-cA-C |]{0,12}",
            q in "[a-cA-C |]{0,12}",
        ) {
            let kp = model_key(&p);
            prop_assert_eq!(key_len(p.as_bytes()) != 0, kp.is_some());
            if let Some(key) = &kp {
                prop_assert_eq!(key_len(p.as_bytes()), key.len());
            }
            let same = kp.is_some() && kp == model_key(&q);
            prop_assert_eq!(same_key(p.as_bytes(), q.as_bytes()), same);
        }
    }
}
