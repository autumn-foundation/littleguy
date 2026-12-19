//! The tag end kernel of the HTML scanners (issue 177): where a tag ends.
//!
//! A `>` ends a tag, but not a `>` in a quoted value. So
//! `<meta content="x > 5">` ends at its last `>`. The kernel reads the
//! bytes of a tag with a small state machine. It is a part of the HTML
//! tokenizer (WHATWG HTML, 13.2.5). A quote opens a value only after `=`,
//! so the `'` of `don't` in plain text opens nothing.
//!
//! When a quoted value does not close, the tag ends at the first `>` in
//! the value. The scan before issue 177 ended there too, so a broken page
//! keeps its text.
//!
//! The scan reads each byte once. A quote that does not close has no
//! quote of its kind after it, so at most two scans in a page read to its
//! end. So a forward pass that calls [`tag_end`] for each tag, and stops
//! at `None`, reads each byte at most three times.
//!
//! `formal/verus/src/tag_end.rs` proves [`tag_end`], `step` and
//! `is_space`. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

// The states of the scan, and the bytes that it looks for. `DOUBLE` and
// `SINGLE` are the quote bytes, and
// also the states inside a value with that quote. `TAG` is the tag name,
// `GAP` is the space before an attribute name, `NAME` is an attribute
// name, `AFTER` is the space after it, `VALUE` is after `=`, and `BARE`
// is a value with no quotes.
// mirror-begin states
const TAG: u8 = 0;
const GAP: u8 = 1;
const NAME: u8 = 2;
const AFTER: u8 = 3;
const VALUE: u8 = 4;
const BARE: u8 = 5;
const DOUBLE: u8 = 34;
const SINGLE: u8 = 39;
const SLASH: u8 = 47;
const EQUALS: u8 = 61;
const GT: u8 = 62;
// mirror-end states

/// Whether `b` is HTML white space: tab, line feed, form feed, return or
/// space.
const fn is_space(b: u8) -> bool {
    // mirror-begin is_space
    b == 9 || b == 10 || b == 12 || b == 13 || b == 32
    // mirror-end is_space
}

/// The state after the byte `b` in the state `state`.
const fn step(state: u8, b: u8) -> u8 {
    // mirror-begin step
    if state == DOUBLE || state == SINGLE {
        if b == state { GAP } else { state }
    } else if state == VALUE {
        if b == DOUBLE || b == SINGLE {
            b
        } else if is_space(b) {
            VALUE
        } else {
            BARE
        }
    } else if state == BARE {
        if is_space(b) { GAP } else { BARE }
    } else if is_space(b) {
        if state == NAME || state == AFTER {
            AFTER
        } else {
            GAP
        }
    } else if b == SLASH {
        GAP
    } else if b == EQUALS && (state == NAME || state == AFTER) {
        VALUE
    } else if state == TAG {
        TAG
    } else {
        NAME
    }
    // mirror-end step
}

/// The index in `p` of the `>` that ends a tag. `p` holds the bytes after
/// the `<` of the tag, and after the `/` of a closing tag. A scan can
/// also start at a space in the tag, or right after the tag name.
///
/// The end is the first `>` outside a quoted value. When a quoted value
/// does not close, the end is the first `>` in that value. `None` when no
/// `>` ends the tag.
#[must_use]
pub const fn tag_end(p: &[u8]) -> Option<usize> {
    // mirror-begin start
    let mut state = TAG;
    let mut opened = 0;
    let mut first = 0;
    let mut i = 0;
    // mirror-end start
    while i < p.len() {
        // mirror-begin scan
        let b = p[i];
        let inside = state == DOUBLE || state == SINGLE;
        if b == GT && !inside {
            return Some(i);
        }
        if b == GT && first < opened {
            first = i;
        }
        if state == VALUE {
            opened = i + 1;
        }
        state = step(state, b);
        i += 1;
        // mirror-end scan
    }
    // mirror-begin tail
    if (state == DOUBLE || state == SINGLE) && first >= opened {
        Some(first)
    } else {
        None
    }
    // mirror-end tail
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn end(tag: &str) -> Option<usize> {
        tag_end(tag.as_bytes())
    }

    #[test]
    fn a_plain_tag_ends_at_its_gt() {
        assert_eq!(end("p>x"), Some(1));
        assert_eq!(end("/div >"), Some(5));
        assert_eq!(end("br/>"), Some(3));
        assert_eq!(end(">"), Some(0));
        assert_eq!(end(""), None);
        assert_eq!(end(" b and c"), None);
    }

    #[test]
    fn a_quoted_gt_does_not_end_the_tag() {
        assert_eq!(end("meta content=\"x > 5\">"), Some(20));
        assert_eq!(end("a title='a>b'>"), Some(13));
        assert_eq!(end("a x = \"a>b\" >"), Some(12));
        assert_eq!(end("a x=\"'>\" y='\">'>"), Some(15));
    }

    #[test]
    fn a_quote_opens_only_after_equals() {
        assert_eq!(end("a b don't >"), Some(10), "a quote in a name");
        assert_eq!(end("a=\"b>\">"), Some(4), "`=` in the tag name");
        assert_eq!(end("a x=y\"z>\""), Some(7), "a value with no quotes");
        assert_eq!(end("a x=\"b\"=\"c>\">"), Some(10), "`=` after a value");
        assert_eq!(end("a x >"), Some(4));
        assert_eq!(end("a x=>"), Some(4), "a missing value");
    }

    #[test]
    fn an_open_quote_ends_at_its_first_gt() {
        assert_eq!(end("a title=\"open>text"), Some(13));
        assert_eq!(end("a x=\"a>b\" y='c>d>"), Some(14));
        assert_eq!(end("a title=\"never"), None);
        assert_eq!(end("a x=\">\""), None, "every `>` is quoted");
    }

    /// The tag end, read plainly: the state before each byte comes from a
    /// fresh walk from the start.
    fn plain(p: &[u8]) -> Option<usize> {
        let state_at = |n: usize| p[..n].iter().fold(TAG, |s, &b| step(s, b));
        let quoted = |s: u8| s == DOUBLE || s == SINGLE;
        if let Some(e) = (0..p.len()).find(|&j| p[j] == GT && !quoted(state_at(j))) {
            return Some(e);
        }
        if !quoted(state_at(p.len())) {
            return None;
        }
        let opened = (1..=p.len())
            .rev()
            .find(|&o| !quoted(state_at(o - 1)))
            .unwrap_or(0);
        (opened..p.len()).find(|&j| p[j] == GT)
    }

    proptest! {
        #[test]
        fn the_kernel_is_the_plain_reading(tag in "[a=\"' />\t]{0,24}") {
            prop_assert_eq!(end(&tag), plain(tag.as_bytes()));
        }

        #[test]
        fn a_tag_with_no_equals_ends_at_its_first_gt(tag in "[a\"' />]{0,24}") {
            prop_assert_eq!(end(&tag), tag.find('>'));
        }

        #[test]
        fn the_end_is_a_gt(tag in ".{0,40}") {
            if let Some(e) = end(&tag) {
                prop_assert_eq!(tag.as_bytes()[e], GT);
            }
        }
    }
}
