//! The topic kernel of a branch (ADR `coding-in-a-project`, issue 214).
//!
//! `propose_branch` pushes the branch `lg/<agent>/<topic>`. git takes a ref
//! name only by the rules of `git check-ref-format`. The kernel takes a
//! topic only when its branch obeys those rules, so git takes the name of
//! the branch.
//!
//! A topic holds 1 to 64 bytes. Each byte is an ASCII letter, a digit, `-`,
//! `_`, `.` or `/`. A `.` or a `/` is never first, never last and never
//! next to another `.` or `/`. No part ends with `.lock` in any case. So no
//! part is empty, starts with `.` or ends with `.`, and no topic holds `..`.
//!
//! The kernel is stricter than git. It also refuses `a./b`, `x.LOCK` and
//! bytes that are not ASCII. These rules are short, and the same on a file
//! system that folds case.
//!
//! `formal/verus/src/branch_topic.rs` proves that the kernel obeys these
//! rules, and only these rules. Each body between the mirror markers
//! matches the proof.

/// The longest topic, in bytes.
pub const MAX_TOPIC: usize = 64;

/// Whether `b` is a mark: `.` or `/`.
const fn is_mark(b: u8) -> bool {
    // mirror-begin is_mark
    b == 46 || b == 47
    // mirror-end is_mark
}

/// Whether a topic can hold `b`.
const fn is_topic_byte(b: u8) -> bool {
    // mirror-begin is_topic_byte
    (48 <= b && b <= 57)
        || (65 <= b && b <= 90)
        || (97 <= b && b <= 122)
        || b == 45
        || b == 95
        || is_mark(b)
    // mirror-end is_topic_byte
}

/// `b` in ASCII lower case.
const fn lower(b: u8) -> u8 {
    // mirror-begin lower
    if 65 <= b && b <= 90 { b + 32 } else { b }
    // mirror-end lower
}

/// Whether a part of `p` ends at `i` with `.lock` in any case. The part
/// ends at `i` when `i` is the last byte or the byte before a `/`.
const fn is_lock_end(p: &[u8], i: usize) -> bool {
    // mirror-begin is_lock_end
    4 <= i
        && i < p.len()
        && p[i - 4] == 46
        && lower(p[i - 3]) == 108
        && lower(p[i - 2]) == 111
        && lower(p[i - 1]) == 99
        && lower(p[i]) == 107
        && (i + 1 == p.len() || p[i + 1] == 47)
    // mirror-end is_lock_end
}

/// Whether the byte at `i` keeps the topic valid.
const fn byte_ok(p: &[u8], i: usize) -> bool {
    // mirror-begin byte_ok
    is_topic_byte(p[i])
        && !(is_mark(p[i]) && (i == 0 || i + 1 == p.len() || is_mark(p[i + 1])))
        && !is_lock_end(p, i)
    // mirror-end byte_ok
}

/// Whether each byte of `p` from `i` on keeps the topic valid. The
/// recursion is as deep as the topic is long.
const fn all_ok(p: &[u8], i: usize) -> bool {
    // mirror-begin all_ok
    i >= p.len() || (byte_ok(p, i) && all_ok(p, i + 1))
    // mirror-end all_ok
}

/// [`is_topic`] on the bytes of a topic.
#[must_use]
pub const fn is_topic_bytes(p: &[u8]) -> bool {
    // mirror-begin is_topic_bytes
    !p.is_empty() && p.len() <= MAX_TOPIC && all_ok(p, 0)
    // mirror-end is_topic_bytes
}

/// Whether `topic` names a branch topic that git takes.
#[must_use]
pub const fn is_topic(topic: &str) -> bool {
    is_topic_bytes(topic.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_topic_is_a_short_ref_name() {
        for topic in [
            "fix",
            "fix-login",
            "a/b",
            "v1.2",
            "-x",
            "a_b/c.d",
            "x.locks",
        ] {
            assert!(is_topic(topic), "{topic}");
        }
        assert!(is_topic(&"a".repeat(MAX_TOPIC)));
    }

    #[test]
    fn a_topic_that_git_refuses_is_refused() {
        for topic in [
            "",
            "/a",
            "a/",
            "a//b",
            ".x",
            "x.",
            "a/.b",
            "..",
            "a..b",
            ".lock",
            "x.lock",
            "a.lock/b",
            "a b",
            "a~b",
            "a^b",
            "a:b",
            "a@{b",
            "a\\b",
            "a*b",
            &"a".repeat(MAX_TOPIC + 1),
        ] {
            assert!(!is_topic(topic), "{topic:?}");
        }
    }

    #[test]
    fn a_topic_is_stricter_than_git() {
        // git takes each of these names. The kernel does not.
        for topic in ["a./b", "x.LoCk", "é"] {
            assert!(!is_topic(topic), "{topic:?}");
        }
    }

    /// The plain reading of a topic, for the property test.
    fn plain(topic: &str) -> bool {
        (1..=MAX_TOPIC).contains(&topic.len())
            && topic
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
            && topic.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && !part.ends_with('.')
                    && !part.to_ascii_lowercase().ends_with(".lock")
            })
            && !topic.contains("..")
    }

    proptest! {
        #[test]
        fn the_kernel_is_the_plain_reading(
            parts in prop::collection::vec(
                prop::sample::select(vec!["a", "Z9", ".", "/", "-", "_", "lock", ".LOCK", " "]),
                0..12,
            )
        ) {
            let topic = parts.concat();
            prop_assert_eq!(is_topic(&topic), plain(&topic), "{:?}", topic);
        }

        #[test]
        fn any_bytes_match_the_plain_reading(topic in "[a-c./_-]{0,10}") {
            prop_assert_eq!(is_topic(&topic), plain(&topic), "{:?}", topic);
        }
    }
}
