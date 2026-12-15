//! The clash kernel of two git refs (ADR `coding-in-a-project`).
//!
//! Git keeps a ref as a file. So `lg/a/x` and `lg/a/x/y` cannot both
//! exist: `lg/a/x` cannot be a file and a folder at the same time. Two
//! names clash when one is the other, a `/`, and more.
//!
//! `formal/verus/src/ref_clash.rs` proves that the kernel is exactly that
//! reading. Each body between the mirror markers matches the proof.

/// Whether `a` and `b` have the same bytes from `i` to `n`. `n` is not
/// more than the length of `a` or of `b`.
const fn same_from(a: &[u8], b: &[u8], i: usize, n: usize) -> bool {
    // mirror-begin same_from
    i >= n || (a[i] == b[i] && same_from(a, b, i + 1, n))
    // mirror-end same_from
}

/// Whether `a` is a folder of `b`: `b` is `a`, a `/` (47), and more.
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
        ] {
            assert!(refs_clash(a, b), "{a} and {b} clash");
        }
    }

    #[test]
    fn a_name_never_clashes_with_itself_or_a_neighbour() {
        for (a, b) in [
            ("lg/mark/a", "lg/mark/a"),
            ("lg/mark/a", "lg/mark/ab"),
            ("lg/mark/a", "lg/mark/a-b"),
            ("lg/mark/a/b", "lg/mark/a/c"),
            ("lg/mark/a", "lg/markx/a"),
            ("", ""),
            ("", "a"),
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
    }
}
