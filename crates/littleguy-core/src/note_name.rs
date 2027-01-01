//! The character kernel of a note name (ADR 0029, issue 141).
//!
//! A note name is one line. It holds no control character, no line or
//! paragraph separator and no `Bidi_Control` code point, such as the
//! override `U+202E`. So no override, embedding or isolate opens in a
//! name.
//!
//! A name can hold other characters that do not show, such as the
//! zero-width joiner of an emoji. The Notes tab shows each one as a mark.
//!
//! `formal/verus/src/note_name.rs` proves the kernel. Each body between
//! the mirror markers matches the proof.

/// Whether `c` is a `Bidi_Control` code point of Unicode.
#[must_use]
pub const fn is_bidi_control(c: u32) -> bool {
    // mirror-begin is_bidi_control
    c == 0x61C
        || c == 0x200E
        || c == 0x200F
        || (0x202A <= c && c <= 0x202E)
        || (0x2066 <= c && c <= 0x2069)
    // mirror-end is_bidi_control
}

/// Whether `c` may appear in a note name: no `Cc` control, no `U+2028`
/// or `U+2029`, and no bidi control.
#[must_use]
pub const fn is_name_char(c: u32) -> bool {
    // mirror-begin is_name_char
    !(c <= 0x1F || (0x7F <= c && c <= 0x9F)) && c != 0x2028 && c != 0x2029 && !is_bidi_control(c)
    // mirror-end is_name_char
}

/// Whether each character of `name` may appear in a note name.
#[must_use]
pub fn is_name_text(name: &str) -> bool {
    name.chars().all(|c| is_name_char(u32::from(c)))
}

/// The SHA-256 of `name` in lower-case hex: a short key of a long name.
#[must_use]
pub fn digest(name: &str) -> String {
    use std::fmt::Write as _;

    use sha2::{Digest as _, Sha256};

    Sha256::digest(name.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The `Bidi_Control` code points of Unicode 16.
    const BIDI: [u32; 12] = [
        0x61C, 0x200E, 0x200F, 0x202A, 0x202B, 0x202C, 0x202D, 0x202E, 0x2066, 0x2067, 0x2068,
        0x2069,
    ];

    /// The second test vector of FIPS 180-2 for SHA-256.
    #[test]
    fn a_digest_is_the_hex_of_the_sha256() {
        assert_eq!(
            digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn each_bidi_control_is_refused() {
        for c in BIDI {
            assert!(is_bidi_control(c), "U+{c:04X}");
            assert!(!is_name_char(c), "U+{c:04X}");
        }
    }

    #[test]
    fn a_line_break_is_refused() {
        for c in ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}', '\0', '\u{7f}'] {
            assert!(!is_name_char(u32::from(c)), "{c:?}");
        }
    }

    #[test]
    fn plain_right_to_left_and_emoji_names_pass() {
        for name in [
            "ui-punchlist",
            "a/b/../c",
            "%?#;=&+",
            "مرحبا",
            "שלום",
            "👨\u{200d}👩\u{200d}👧",
            "🙂",
            "e\u{301}",
        ] {
            assert!(is_name_text(name), "{name:?}");
        }
    }

    #[test]
    fn the_edges_of_each_range_are_exact() {
        for c in [
            0x20, 0x7E, 0xA0, 0x61B, 0x61D, 0x200C, 0x200D, 0x2027, 0x202F, 0x2065, 0x206A,
        ] {
            assert!(is_name_char(c), "U+{c:04X}");
        }
        for c in [0x0, 0x1F, 0x7F, 0x80, 0x9F, 0x2028, 0x2029, 0x202A, 0x2069] {
            assert!(!is_name_char(c), "U+{c:04X}");
        }
    }

    #[test]
    fn the_report_of_issue_141_is_refused() {
        assert!(!is_name_text("\u{202e}txt.live"));
        assert!(!is_name_text("a\u{2066}b"));
    }

    proptest! {
        #[test]
        fn the_kernel_matches_the_standard_library(c in any::<char>()) {
            let point = u32::from(c);
            let expected = !c.is_control()
                && c != '\u{2028}'
                && c != '\u{2029}'
                && !BIDI.contains(&point);
            prop_assert_eq!(is_name_char(point), expected);
            prop_assert_eq!(is_bidi_control(point), BIDI.contains(&point));
        }
    }
}
