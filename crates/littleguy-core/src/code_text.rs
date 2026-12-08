//! The shown text of script code (ADR 0046, issue 119).
//!
//! The owner accepts exactly what the owner read. So each view of a
//! script marks each code point that does not show, such as a carriage
//! return, a zero-width space or a bidi override. A mark is the code point
//! as `<U+XXXX>`. Tab and line feed stay as they are.
//!
//! [`marks`] is the kernel. `formal/verus/src/code_text.rs` proves it.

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

/// `code` with each code point that does not show as its [`mark`].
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

/// The warning for `count` code points that do not show, or nothing for
/// none. The count lets the owner tell a real mark from text that only
/// looks like one.
#[must_use]
pub fn warning(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some(String::from(
            "This script holds 1 character that does not show. It shows as <U+XXXX>.",
        )),
        _ => Some(format!(
            "This script holds {count} characters that do not show. Each one shows as \
             <U+XXXX>."
        )),
    }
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
    fn the_warning_counts_the_marks() {
        assert_eq!(warning(0), None);
        assert_eq!(
            warning(1).as_deref(),
            Some("This script holds 1 character that does not show. It shows as <U+XXXX>.")
        );
        assert_eq!(
            warning(3).as_deref(),
            Some("This script holds 3 characters that do not show. Each one shows as <U+XXXX>.")
        );
    }

    proptest! {
        /// The pieces hold `code` whole, in order. A plain piece is never
        /// empty, and it holds no code point that the kernel marks.
        #[test]
        fn the_pieces_hold_the_code(code in any::<String>()) {
            let mut back = String::new();
            let mut count = 0;
            for piece in pieces(&code) {
                match piece {
                    Piece::Plain(plain) => {
                        prop_assert!(!plain.is_empty());
                        back.push_str(plain);
                    }
                    Piece::Hidden(c) => {
                        back.push(c);
                        count += 1;
                    }
                }
            }
            prop_assert_eq!(back, code.clone());
            prop_assert_eq!(count, hidden(&code));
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
