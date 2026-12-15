//! The clash kernel of two git refs (ADR `coding-in-a-project`).
//!
//! Git can keep a ref as a file. So git refuses a ref that needs a file
//! and a folder with the same name: `lg/a/x` and `lg/a/x/y` cannot both
//! exist. Two names clash when one name starts with the other name and
//! then a `/`.
//!
//! The kernel compares bytes and does not fold case. A Sprite keeps its
//! refs on a Linux file system, which keeps case.
//!
//! `formal/verus/src/ref_clash.rs` proves that the kernel is exactly that
//! reading. Each body between the mirror markers matches the proof, and
//! `verus_mirror` fails when they drift.

/// Whether `a` and `b` have the same byte at each position from `i` up
/// to, but not including, `n`. The caller keeps `n` at or below the
/// length of `a` and of `b`.
const fn same_from(a: &[u8], b: &[u8], i: usize, n: usize) -> bool {
    // mirror-begin same_from
    i >= n || (a[i] == b[i] && same_from(a, b, i + 1, n))
    // mirror-end same_from
}

/// Whether `a` is a folder of `b`: `b` starts with `a` and then a `/`
/// (byte 47).
const fn is_folder_of(a: &[u8], b: &[u8]) -> bool {
    // mirror-begin is_folder_of
    a.len() < b.len() && b[a.len()] == 47 && same_from(a, b, 0, a.len())
    // mirror-end is_folder_of
}

/// [`refs_clash`] on the bytes of two names.
#[must_use]
pub const fn refs_clash_bytes(a: &[u8], b: &[u8]) -> bool {
    // mirror-begin refs_clash_bytes
    is_folder_of(a, b) || is_folder_of(b, a)
    // mirror-end refs_clash_bytes
}

/// Whether the refs `a` and `b` cannot both exist.
#[must_use]
pub const fn refs_clash(a: &str, b: &str) -> bool {
    refs_clash_bytes(a.as_bytes(), b.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_name_clashes_with_its_folder_in_both_orders() {
        for (a, b) in [
            ("lg/mark/a", "lg/mark/a/b"),
            ("lg/mark/a/b", "lg/mark/a"),
            ("lg", "lg/mark/a"),
            ("lg/mark/a", "lg/mark/a/b/c"),
            ("a", "a/"),
        ] {
            assert!(refs_clash(a, b), "{a} and {b} clash");
        }
    }

    #[test]
    fn a_name_never_clashes_with_itself_or_a_near_name() {
        for (a, b) in [
            ("lg/mark/a", "lg/mark/a"),
            ("lg/mark/a", "lg/mark/ab"),
            ("lg/mark/a", "lg/mark/a-b"),
            ("lg/mark/a/b", "lg/mark/a/c"),
            ("lg/mark/a", "lg/markx/a"),
            ("", ""),
            ("", "a"),
            // The byte after the shorter name is `/`, but the start differs.
            ("lg/mark/a", "lg/mbrk/a/b"),
            ("ab", "ba/x"),
        ] {
            assert!(!refs_clash(a, b), "{a} and {b} do not clash");
        }
    }

    /// The plain reading of a clash, for the property test.
    fn plain(a: &str, b: &str) -> bool {
        let folder_of =
            |a: &str, b: &str| b.strip_prefix(a).is_some_and(|rest| rest.starts_with('/'));
        folder_of(a, b) || folder_of(b, a)
    }

    proptest! {
        #[test]
        fn the_kernel_is_the_plain_reading(a in "[ab/]{0,6}", b in "[ab/]{0,6}") {
            prop_assert_eq!(refs_clash(&a, &b), plain(&a, &b));
            prop_assert_eq!(refs_clash(&a, &b), refs_clash(&b, &a));
            prop_assert!(!refs_clash(&a, &a));
        }

        #[test]
        fn the_kernel_finds_each_deep_clash_and_only_that(
            a in "[ab/]{0,6}",
            rest in "[ab/]{0,4}",
            flip in 0usize..8,
        ) {
            let b = format!("{a}/{rest}");
            prop_assert!(refs_clash(&a, &b));
            // A change of one byte of the start can end the clash.
            let mut changed = b.into_bytes();
            if let Some(byte) = changed.get_mut(flip) {
                *byte = if *byte == b'a' { b'b' } else { b'a' };
            }
            let changed = String::from_utf8(changed).unwrap();
            prop_assert_eq!(refs_clash(&a, &changed), plain(&a, &changed));
        }
    }
}
