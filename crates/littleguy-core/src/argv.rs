//! The argv text of a script run (ADR 0046, issue 117).
//!
//! `lg scripts` shows the arguments of each run with [`text`]. The text is
//! a JSON array of strings. Each argv entry is one string, so a space in an
//! entry, an empty entry and two entries all look different. The Scripts
//! tab shows the same text, with each [`entry`] in its own `bdi`.
//!
//! The text escapes each quote, backslash and control character. It also
//! escapes each character that does not show, such as a zero-width space
//! or a bidi override, as `\uXXXX`. So no character can hide in the text,
//! and no control character can change the order of other text. The
//! standard library decides which characters show. [`is_hidden`] adds
//! the characters that it lets through but that draw nothing.
//!
//! `formal/verus/src/argv.rs` proves the escape kernel. Each body between
//! the mirror markers matches the proof.

use std::fmt::Write as _;

/// Whether `c` draws nothing: a `Default_Ignorable_Code_Point` of
/// Unicode, or the Braille blank `U+2800`. Some are letters, such as the
/// Hangul fillers, so `escape_debug` does not escape them.
#[must_use]
pub const fn is_hidden(c: u32) -> bool {
    // mirror-begin is_hidden
    c == 0xAD
        || c == 0x34F
        || c == 0x61C
        || (0x115F <= c && c <= 0x1160)
        || (0x17B4 <= c && c <= 0x17B5)
        || (0x180B <= c && c <= 0x180F)
        || (0x200B <= c && c <= 0x200F)
        || (0x202A <= c && c <= 0x202E)
        || (0x2060 <= c && c <= 0x206F)
        || c == 0x2800
        || c == 0x3164
        || (0xFE00 <= c && c <= 0xFE0F)
        || c == 0xFEFF
        || c == 0xFFA0
        || (0xFFF0 <= c && c <= 0xFFF8)
        || (0x1_BCA0 <= c && c <= 0x1_BCA3)
        || (0x1_D173 <= c && c <= 0x1_D17A)
        || (0xE_0000 <= c && c <= 0xE_0FFF)
    // mirror-end is_hidden
}

/// The escape of the code point `c`. `shows` is true when the standard
/// library reports `c` as visible.
///
/// The result is `0` for a plain code point that shows as itself.
/// Otherwise it is the ASCII byte after the backslash: `"`, `\`, `n`, `t`
/// or `r` for a short escape, or `u` for a `\uXXXX` escape.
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
    } else if c < 32 || c == 127 || is_hidden(c) || !shows {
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

/// Whether `c` is visible. `after_plain` is true when the character before
/// `c` shows as itself.
///
/// A combining mark shows only after a plain character. After a quote or
/// an escape, the mark joins that character. So the text escapes the mark.
pub(crate) fn shows(c: char, after_plain: bool) -> bool {
    // `escape_debug` escapes `'`, but `'` shows.
    if c == '\'' {
        return true;
    }
    if !after_plain {
        return c.escape_debug().nth(1).is_none();
    }
    // Put a base letter before `c`. Then `escape_debug` does not escape a
    // combining mark.
    let mut probe = String::from("a");
    probe.push(c);
    probe.escape_debug().nth(2).is_none()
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

/// One argv entry `arg` as the body of a JSON string, with no quotes.
#[must_use]
pub fn entry(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len());
    let mut after_plain = false;
    for c in arg.chars() {
        after_plain = push(&mut out, c, after_plain);
    }
    out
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
        out.push_str(&entry(arg));
        out.push('"');
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::collection::vec;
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
    fn characters_that_draw_nothing_escape() {
        assert_eq!(argv(&["\u{3164}"]), r#"["\u3164"]"#);
        assert_eq!(argv(&["\u{2800}"]), r#"["\u2800"]"#);
        assert_eq!(argv(&["a\u{34f}"]), r#"["a\u034f"]"#);
        assert_eq!(argv(&["a\u{fe00}"]), r#"["a\ufe00"]"#);
        assert_eq!(argv(&["a\u{e0100}"]), r#"["a\udb40\udd00"]"#);
        let hidden = ('\0'..=char::MAX).filter(|&c| is_hidden(u32::from(c)));
        let mut count = 0;
        for c in hidden {
            let shown = argv(&[&format!("a{c}")]);
            assert!(shown.starts_with(r#"["a\u"#), "{c:?} shows as {shown}");
            count += 1;
        }
        assert_eq!(count, 4_175);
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
        fn the_text_reads_back_as_the_argv(args in vec(any::<String>(), 0..6)) {
            let shown = text(&args);
            let back: Vec<String> = serde_json::from_str(&shown)
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(back, args);
        }

        /// Each character of the text shows, and no combining mark
        /// joins a quote or an escape.
        #[test]
        fn no_character_hides_in_the_text(args in vec(any::<String>(), 0..6)) {
            let shown: Vec<char> = text(&args).chars().collect();
            let mut at = 0;
            let mut after_plain = false;
            while let Some(&c) = shown.get(at) {
                prop_assert!(!is_hidden(u32::from(c)), "{c:?} draws nothing");
                if c == '\\' {
                    at += if shown.get(at + 1) == Some(&'u') { 6 } else { 2 };
                    after_plain = false;
                    continue;
                }
                prop_assert!(c == '"' || shows(c, after_plain), "{c:?} hides in {shown:?}");
                after_plain = c != '"';
                at += 1;
            }
        }

        /// Text with no character to escape stays as `Debug` writes it,
        /// so `lg scripts` reads as before.
        #[test]
        fn plain_text_matches_debug(args in vec("[ -!#-\\[\\]-~]*", 0..6)) {
            prop_assert_eq!(text(&args), format!("{args:?}"));
        }
    }
}
