//! The shown text of script code (ADR 0046, issue 119).
//!
//! The owner accepts exactly what the owner read. So each view of a
//! script shows a mark for each code point that does not show, such as a
//! carriage return, a zero-width space or a bidi override. A mark is the
//! code point as `<U+XXXX>`. Tab and line feed stay as they are. The UI
//! calls such a code point a hidden character.
//!
//! [`marks`] is the kernel. `formal/verus/src/code_text.rs` proves it.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::argv::{is_hidden, shows};

/// Whether the code point `c` shows as a mark. `shows` is true when the
/// standard library reports `c` as visible.
#[must_use]
pub const fn marks(c: u32, shows: bool) -> bool {
    // mirror-begin marks
    c != 9 && c != 10 && (c < 32 || c == 127 || is_hidden(c) || !shows)
    // mirror-end marks
}

/// One piece of shown code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    /// Text that shows as it is. It is never empty.
    Plain(&'a str),
    /// One code point that does not show.
    Hidden(char),
}

/// Whether `c` is visible in code. `after_plain` is true when the
/// character before `c` shows as itself.
///
/// `escape_debug` escapes a quote and a backslash, but both show in code.
fn visible(c: char, after_plain: bool) -> bool {
    c == '"' || c == '\\' || shows(c, after_plain)
}

/// The pieces of `code`, in order.
///
/// A combining mark shows only after a plain character. After a tab, a
/// line feed or a mark, it joins nothing, so it is a mark too.
#[must_use]
pub fn pieces(code: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut after_plain = false;
    for (at, c) in code.char_indices() {
        if marks(u32::from(c), visible(c, after_plain)) {
            if start < at {
                out.push(Piece::Plain(&code[start..at]));
            }
            out.push(Piece::Hidden(c));
            start = at + c.len_utf8();
            after_plain = false;
        } else {
            after_plain = c != '\t' && c != '\n';
        }
    }
    if start < code.len() {
        out.push(Piece::Plain(&code[start..]));
    }
    out
}

/// The mark of the code point `c`, such as `<U+000D>`.
#[must_use]
pub fn mark(c: char) -> String {
    format!("<U+{:04X}>", u32::from(c))
}

/// `code`, with a [`mark`] in place of each code point that does not show.
#[must_use]
pub fn text(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    for piece in pieces(code) {
        match piece {
            Piece::Plain(plain) => out.push_str(plain),
            Piece::Hidden(c) => out.push_str(&mark(c)),
        }
    }
    out
}

/// How many code points of `code` do not show.
#[must_use]
pub fn hidden(code: &str) -> usize {
    pieces(code)
        .iter()
        .filter(|piece| matches!(piece, Piece::Hidden(_)))
        .count()
}

/// How many code points the warning names. A hostile draft can hold
/// thousands, and the warning stays short.
const NAMED: usize = 8;

/// The warning for the code points of `texts` that do not show. It is
/// `None` when each code point shows.
///
/// The warning names each code point with its count. So one bidi control
/// cannot hide among many carriage returns.
#[must_use]
pub fn warning(texts: &[&str]) -> Option<String> {
    let mut counts = BTreeMap::new();
    for text in texts {
        for piece in pieces(text) {
            if let Piece::Hidden(c) = piece {
                *counts.entry(c).or_insert(0_usize) += 1;
            }
        }
    }
    let total: usize = counts.values().sum();
    let mut out = format!("This script holds {total} ");
    match counts.iter().next() {
        None => return None,
        Some((c, _)) if total == 1 => {
            let _ = write!(
                out,
                "character that does not show: U+{:04X}. It has a <U+XXXX> mark. Such a \
                 character can make code do a thing that you do not see. Accept the script \
                 only if you expect it.",
                u32::from(*c)
            );
            return Some(out);
        }
        Some(_) => out.push_str("characters that do not show: "),
    }
    for (index, (c, count)) in counts.iter().take(NAMED).enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{count} × U+{:04X}", u32::from(*c));
    }
    if counts.len() > NAMED {
        let _ = write!(out, ", and {} more", counts.len() - NAMED);
    }
    out.push_str(
        ". Each one has a <U+XXXX> mark. Such characters can make code do a thing that you do \
         not see. Accept the script only if you expect them.",
    );
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The draft of issue 119, as `propose_script` stores it.
    const ISSUE: &str = "print(\"x\")\n\tindented\r\nend   ";

    #[test]
    fn a_carriage_return_shows_as_a_mark() {
        assert_eq!(text(ISSUE), "print(\"x\")\n\tindented<U+000D>\nend   ");
        assert_eq!(hidden(ISSUE), 1);
        assert_eq!(
            pieces(ISSUE),
            [
                Piece::Plain("print(\"x\")\n\tindented"),
                Piece::Hidden('\r'),
                Piece::Plain("\nend   "),
            ]
        );
    }

    #[test]
    fn tab_and_line_feed_stay() {
        assert_eq!(text("a\tb\nc\n"), "a\tb\nc\n");
        assert_eq!(hidden("a\tb\nc\n"), 0);
        assert_eq!(pieces(""), []);
    }

    #[test]
    fn controls_show_as_marks() {
        assert_eq!(
            text("\u{0}\u{1b}[2J\u{7f}\u{85}\u{8}"),
            "<U+0000><U+001B>[2J<U+007F><U+0085><U+0008>"
        );
        assert_eq!(text("a\rb"), "a<U+000D>b");
    }

    #[test]
    fn invisible_and_layout_code_points_show_as_marks() {
        assert_eq!(text("a\u{200b}b"), "a<U+200B>b");
        assert_eq!(text("\u{202e}cba\u{202c}"), "<U+202E>cba<U+202C>");
        assert_eq!(text("\u{2066}x\u{2069}"), "<U+2066>x<U+2069>");
        assert_eq!(text("rm\u{a0}-rf"), "rm<U+00A0>-rf");
        assert_eq!(text("\u{feff}x"), "<U+FEFF>x");
        assert_eq!(text("a\u{2028}b\u{2029}"), "a<U+2028>b<U+2029>");
        assert_eq!(text("\u{e0041}"), "<U+E0041>");
    }

    #[test]
    fn visible_code_stays_as_it_is() {
        let code = "s = 'it''s' + \"\\n\" # <U+000D> é \u{1f600}\n";
        assert_eq!(text(code), code);
        assert_eq!(hidden(code), 0);
        let hindi = "\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947}";
        assert_eq!(text(hindi), hindi);
        assert_eq!(text("e\u{301}"), "e\u{301}");
    }

    #[test]
    fn a_combining_mark_with_no_base_shows_as_a_mark() {
        assert_eq!(text("\u{301}e"), "<U+0301>e");
        assert_eq!(text("a\n\u{301}"), "a\n<U+0301>");
        assert_eq!(text("\t\u{301}"), "\t<U+0301>");
        assert_eq!(text("\u{200b}\u{301}"), "<U+200B><U+0301>");
    }

    #[test]
    fn each_code_point_that_draws_nothing_shows_as_a_mark() {
        let found = ('\0'..=char::MAX)
            .filter(|&c| is_hidden(u32::from(c)))
            .inspect(|&c| {
                let code = format!("a{c}");
                assert_eq!(text(&code), format!("a{}", mark(c)), "{c:?}");
            })
            .count();
        assert_eq!(found, 4_175);
    }

    #[test]
    fn the_kernel_keeps_tab_and_line_feed_only() {
        assert!(!marks(9, false));
        assert!(!marks(10, false));
        assert!(marks(13, true));
        assert!(marks(0x7F, true));
        assert!(marks(0x200B, true));
        assert!(marks(u32::from('x'), false));
        assert!(!marks(u32::from('x'), true));
    }

    #[test]
    fn the_warning_counts_each_code_point() {
        assert_eq!(warning(&["", "echo hi\n"]), None);
        assert_eq!(
            warning(&["a\rb"]).as_deref(),
            Some(
                "This script holds 1 character that does not show: U+000D. It has a <U+XXXX> \
                 mark. Such a character can make code do a thing that you do not see. Accept \
                 the script only if you expect it."
            )
        );
        assert_eq!(
            warning(&["Say \u{202e}ih.", "a\r\nb\r\n\u{1b}"]).as_deref(),
            Some(
                "This script holds 4 characters that do not show: 2 × U+000D, 1 × U+001B, \
                 1 × U+202E. Each one has a <U+XXXX> mark. Such characters can make code do \
                 a thing that you do not see. Accept the script only if you expect them."
            )
        );
    }

    #[test]
    fn the_warning_names_at_most_eight_code_points() {
        let code: String = ('\u{e0001}'..='\u{e000a}').collect();
        let shown = warning(&[&code]).unwrap_or_default();
        assert!(
            shown.contains("1 × U+E0008, and 2 more. Each one"),
            "{shown}"
        );
        assert!(!shown.contains("U+E0009"), "{shown}");
    }

    /// A seed that proptest found once: a variation selector with no base.
    #[test]
    fn a_variation_selector_alone_shows_as_a_mark() {
        assert_eq!(text("\u{fe00}"), "<U+FE00>");
        assert_eq!(hidden("\u{fe00}"), 1);
    }

    proptest! {
        /// The pieces hold `code` whole, in order. A plain piece is never
        /// empty. Each code point of a plain piece is one that the kernel
        /// keeps, and each hidden piece is one that it marks.
        #[test]
        fn the_pieces_hold_the_code(code in any::<String>()) {
            let mut back = String::new();
            let mut after_plain = false;
            for piece in pieces(&code) {
                match piece {
                    Piece::Plain(plain) => {
                        prop_assert!(!plain.is_empty());
                        for c in plain.chars() {
                            let shows = visible(c, after_plain);
                            prop_assert!(!marks(u32::from(c), shows), "{c:?} stays plain");
                            after_plain = c != '\t' && c != '\n';
                        }
                        back.push_str(plain);
                    }
                    Piece::Hidden(c) => {
                        let shows = visible(c, after_plain);
                        prop_assert!(marks(u32::from(c), shows), "{c:?} is marked");
                        after_plain = false;
                        back.push(c);
                    }
                }
            }
            prop_assert_eq!(back, code);
        }

        /// The text holds no control other than tab and line feed, and no
        /// code point that draws nothing.
        #[test]
        fn nothing_hides_in_the_text(code in any::<String>()) {
            for c in text(&code).chars() {
                let point = u32::from(c);
                prop_assert!(point == 9 || point == 10 || !c.is_control(), "{c:?}");
                prop_assert!(!is_hidden(point), "{c:?}");
            }
        }

        /// Printable ASCII with tab and line feed stays as it is.
        #[test]
        fn plain_code_stays(code in "[ -~\t\n]*") {
            prop_assert_eq!(hidden(&code), 0);
            prop_assert_eq!(text(&code), code);
        }
    }
}
