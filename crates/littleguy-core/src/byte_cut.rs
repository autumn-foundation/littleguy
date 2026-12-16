//! The byte cut kernel (issue #391).
//!
//! `String::truncate` panics when its cut falls inside a character.
//! [`fit`] moves the cut back to the start of that character. It gives the
//! same result as `str::floor_char_boundary`. The kernel repeats that
//! function so that Verus can prove it.
//!
//! `formal/verus/src/byte_cut.rs` proves the kernel. Each body between
//! the mirror markers matches the proof.

/// The length in bytes of the longest prefix of `text` that fits in `max`
/// bytes and does not split a character.
#[must_use]
pub const fn fit(text: &str, max: usize) -> usize {
    floor(text.as_bytes(), max)
}

/// Cuts `text` to at most `max` bytes. The cut never splits a character.
pub fn cut(text: &mut String, max: usize) {
    text.truncate(fit(text, max));
}

/// The last index at or before `max` where a cut of `bytes` is allowed:
/// the end, the start, or a byte that is not a continuation byte.
///
/// The recursion goes back one byte for each continuation byte. UTF-8 has
/// at most three continuation bytes in a row. So the recursion is at most
/// four calls deep.
const fn floor(bytes: &[u8], max: usize) -> usize {
    // mirror-begin floor
    if max >= bytes.len() {
        bytes.len()
    } else if max == 0 || bytes[max] & 0xC0 != 0x80 {
        max
    } else {
        floor(bytes, max - 1)
    }
    // mirror-end floor
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_cut_inside_a_character_goes_back_to_its_start() {
        // "é" is bytes 1 and 2, "€" is bytes 3 to 5.
        let text = "aé€";
        assert_eq!(fit(text, 2), 1);
        assert_eq!(fit(text, 3), 3);
        assert_eq!(fit(text, 4), 3);
        assert_eq!(fit(text, 5), 3);
        assert_eq!(fit(text, 6), 6);
    }

    #[test]
    fn a_text_that_fits_stays_whole() {
        assert_eq!(fit("abc", 3), 3);
        assert_eq!(fit("abc", usize::MAX), 3);
        assert_eq!(fit("", 0), 0);
    }

    #[test]
    fn a_limit_of_zero_keeps_nothing() {
        assert_eq!(fit("é", 0), 0);
        let mut text = String::from("é");
        cut(&mut text, 0);
        assert_eq!(text, "");
    }

    #[test]
    fn a_four_byte_character_is_kept_whole_or_not_at_all() {
        let text = "😀😀";
        for max in 0..4 {
            assert_eq!(fit(text, max), 0);
        }
        for max in 4..8 {
            assert_eq!(fit(text, max), 4);
        }
        assert_eq!(fit(text, 8), 8);
    }

    #[test]
    fn a_cut_keeps_the_start_of_the_text() {
        let mut text = format!("{}é", "a".repeat(255));
        cut(&mut text, 256);
        assert_eq!(text, "a".repeat(255));
    }

    proptest! {
        /// The kernel agrees with `str::floor_char_boundary` of the
        /// standard library.
        #[test]
        fn the_fit_is_the_floor_of_the_standard_library(text in any::<String>()) {
            for max in 0..=text.len() + 4 {
                prop_assert_eq!(fit(&text, max), text.floor_char_boundary(max));
            }
        }

        /// A cut never panics, keeps a prefix of the text, and fits.
        #[test]
        fn a_cut_fits_and_keeps_a_prefix(text in any::<String>(), max in 0usize..64) {
            let mut cut_text = text.clone();
            cut(&mut cut_text, max);
            prop_assert!(cut_text.len() <= max);
            prop_assert!(text.starts_with(&cut_text));
            prop_assert!(max.min(text.len()) - cut_text.len() < 4);
        }
    }
}
