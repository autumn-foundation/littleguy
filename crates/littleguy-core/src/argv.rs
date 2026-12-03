//! The argv text of a script run (ADR 0046, issue 117).
//!
//! `lg scripts` and the Scripts tab show the arguments of each run with
//! [`text`]. The text is a JSON array of strings. Each argv entry is one
//! string, so a space in an entry, an empty entry and two entries all look
//! different.
//!
//! The text escapes each quote, backslash and control character. It also
//! escapes each character that does not show, such as a zero-width space
//! or a bidi override, as `\uXXXX`. So no character can hide in the text
//! or move other text. The standard library decides which characters
//! show.
//!
//! `formal/verus/src/argv.rs` proves the escape kernel. Each body between
//! the mirror markers matches the proof.

use std::fmt::Write as _;

/// The escape of the code point `c`. `shows` tells if `c` is visible.
///
/// The result is `0` for a plain code point that shows as itself. It is
/// the letter of a short escape (`"`, `\`, `n`, `t`, `r`) or `u` for a
/// `\uXXXX` escape.
const fn escape(c: u32, shows: bool) -> u8 {
    // mirror-begin escape
    if c == 34 {
        34
    } else if c == 92 {
        92
    } else if c == 10 {
        110
    } else if c == 9 {
        116
    } else if c == 13 {
        114
    } else if c < 32 || c == 127 || !shows {
        117
    } else {
        0
    }
    // mirror-end escape
}

/// The UTF-16 surrogate pair of a code point `c` above `U+FFFF`. The
/// caller makes sure that `c` is in `0x1_0000..=0x10_FFFF`.
const fn surrogates(c: u32) -> (u32, u32) {
    // mirror-begin surrogates
    (
        0xD800 + (c - 0x1_0000) / 0x400,
        0xDC00 + (c - 0x1_0000) % 0x400,
    )
    // mirror-end surrogates
}

/// Whether `c` is visible. `after_plain` tells if the character before
/// `c` shows as itself.
///
/// A combining mark shows only after a plain character. Elsewhere it
/// joins a quote or an escape, so it escapes.
fn shows(c: char, after_plain: bool) -> bool {
    // `escape_debug` escapes `'`, but `'` shows.
    if c == '\'' {
        return true;
    }
    if !after_plain {
        return c.escape_debug().nth(1).is_none();
    }
    // Put a base letter before `c`. Then `escape_debug` does not escape a
    // combining mark.
    let mut probe = [0_u8; 5];
    probe[0] = b'a';
    let len = c.encode_utf8(&mut probe[1..]).len();
    std::str::from_utf8(&probe[..=len]).is_ok_and(|s| s.escape_debug().nth(2).is_none())
}

/// Adds `c` to `out`, escaped as the kernel says. Returns whether `c`
/// shows as itself.
fn push(out: &mut String, c: char, after_plain: bool) -> bool {
    let code = u32::from(c);
    let letter = escape(code, shows(c, after_plain));
    match letter {
        0 => out.push(c),
        117 if code > 0xFFFF => {
            let (high, low) = surrogates(code);
            let _ = write!(out, "\\u{high:04x}\\u{low:04x}");
        }
        117 => {
            let _ = write!(out, "\\u{code:04x}");
        }
        _ => {
            out.push('\\');
            out.push(char::from(letter));
        }
    }
    letter == 0
}

/// The argv `args` as a JSON array, such as `["a b", ""]`.
#[must_use]
pub fn text(args: &[String]) -> String {
    let mut out = String::from("[");
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push('"');
        let mut after_plain = false;
        for c in arg.chars() {
            after_plain = push(&mut out, c, after_plain);
        }
        out.push('"');
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn argv(args: &[&str]) -> String {
        text(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn each_argv_entry_shows_once() {
        assert_eq!(argv(&["a b"]), r#"["a b"]"#);
        assert_eq!(argv(&["a", "b"]), r#"["a", "b"]"#);
        assert_eq!(argv(&["x", ""]), r#"["x", ""]"#);
        assert_eq!(argv(&[""]), r#"[""]"#);
        assert_eq!(argv(&[]), "[]");
    }

    #[test]
    fn quotes_backslashes_and_controls_escape() {
        assert_eq!(argv(&[r#"a", "b"#]), r#"["a\", \"b"]"#);
        assert_eq!(argv(&["\\"]), r#"["\\"]"#);
        assert_eq!(argv(&["\n\t\r"]), r#"["\n\t\r"]"#);
        assert_eq!(
            argv(&["\u{0}\u{1b}\u{7f}\u{85}"]),
            r#"["\u0000\u001b\u007f\u0085"]"#
        );
    }

    #[test]
    fn invisible_characters_escape() {
        assert_eq!(argv(&["a\u{200b}"]), r#"["a\u200b"]"#);
        assert_eq!(argv(&["\u{202e}cba"]), r#"["\u202ecba"]"#);
        assert_eq!(argv(&["a\u{a0}b"]), r#"["a\u00a0b"]"#);
        assert_eq!(argv(&["\u{feff}"]), r#"["\ufeff"]"#);
        assert_eq!(argv(&["\u{e0041}"]), r#"["\udb40\udc41"]"#);
    }

    #[test]
    fn visible_text_stays_as_it_is() {
        assert_eq!(argv(&["--out /x", "it's"]), r#"["--out /x", "it's"]"#);
        let hindi = "\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947}";
        let accent = "e\u{301}";
        assert_eq!(
            argv(&[hindi, "\u{1f600}", accent]),
            format!("[\"{hindi}\", \"\u{1f600}\", \"{accent}\"]")
        );
        assert_eq!(argv(&["<i>x</i>"]), r#"["<i>x</i>"]"#);
    }

    #[test]
    fn a_combining_mark_escapes_after_a_quote_or_an_escape() {
        assert_eq!(argv(&["\u{301}e"]), r#"["\u0301e"]"#);
        assert_eq!(argv(&["\"\u{301}"]), r#"["\"\u0301"]"#);
        assert_eq!(argv(&["\n\u{301}"]), r#"["\n\u0301"]"#);
        assert_eq!(argv(&["\u{200b}\u{301}"]), r#"["\u200b\u0301"]"#);
    }

    #[test]
    fn the_surrogates_cover_the_edges() {
        assert_eq!(surrogates(0x1_0000), (0xD800, 0xDC00));
        assert_eq!(surrogates(0x10_FFFF), (0xDBFF, 0xDFFF));
    }

    proptest! {
        /// The text is JSON that reads back as the same argv. So two
        /// different argvs never show the same text.
        #[test]
        fn the_text_reads_back_as_the_argv(args in proptest::collection::vec(any::<String>(), 0..6)) {
            let shown = text(&args);
            let back: Vec<String> = serde_json::from_str(&shown).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(back, args);
        }

        /// Each character of the text shows, and no combining mark
        /// joins a quote or an escape.
        #[test]
        fn no_character_hides_in_the_text(args in proptest::collection::vec(any::<String>(), 0..6)) {
            let shown: Vec<char> = text(&args).chars().collect();
            let mut at = 0;
            let mut after_plain = false;
            while let Some(&c) = shown.get(at) {
                if c == '\\' {
                    at += if shown.get(at + 1) == Some(&'u') { 6 } else { 2 };
                    after_plain = false;
                    continue;
                }
                prop_assert!(c == '"' || shows(c, after_plain), "{:?} hides in {:?}", c, shown);
                after_plain = c != '"';
                at += 1;
            }
        }

        /// Text with no character to escape stays as `Debug` writes it,
        /// so `lg scripts` reads as before.
        #[test]
        fn plain_text_matches_debug(args in proptest::collection::vec("[ -!#-\\[\\]-~]*", 0..6)) {
            prop_assert_eq!(text(&args), format!("{args:?}"));
        }
    }
}
