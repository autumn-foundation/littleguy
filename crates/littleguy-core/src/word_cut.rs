//! A cut of a text that never splits a word.
//!
//! A model reads the summary of a tool. A part of a word there reads as
//! another word (issue #274).

/// `text`, at most `max` characters. A longer text ends after a whole
/// word, with `…`. A text with no space before the limit has no whole word
/// to keep, so the cut falls at the limit.
#[must_use]
pub fn cut(text: &str, max: usize) -> String {
    if text.chars().nth(max).is_none() {
        return text.to_owned();
    }
    // One character stays free for the mark.
    let Some((at, next)) = max.checked_sub(1).and_then(|n| text.char_indices().nth(n)) else {
        return String::new();
    };
    let head = &text[..at];
    let whole = if next.is_whitespace() {
        head
    } else {
        head.rfind(char::is_whitespace)
            .map_or(head, |end| &head[..end])
    };
    format!("{}…", whole.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_long_text_ends_at_a_whole_word() {
        assert_eq!(cut("one two three", 9), "one two…");
        assert_eq!(cut("one two three", 10), "one two…");
        // The word before the space ends right at the mark.
        assert_eq!(cut("one two three", 8), "one two…");
        assert_eq!(cut("one two three", 7), "one…");
    }

    #[test]
    fn a_text_that_fits_stays_whole() {
        assert_eq!(cut("one two", 7), "one two");
        assert_eq!(cut("éé", 2), "éé");
        assert_eq!(cut("", 0), "");
    }

    #[test]
    fn a_text_with_no_space_is_cut_at_the_limit() {
        assert_eq!(cut("ééééé", 3), "éé…");
        assert_eq!(cut("abc", 1), "…");
        assert_eq!(cut("abc", 0), "");
    }

    proptest! {
        /// A cut text is whole words of the text and the mark.
        #[test]
        fn a_cut_never_splits_a_word(
            words in prop::collection::vec("[a-zé]{1,12}", 1..60),
            max in 14usize..200,
        ) {
            let text = words.join(" ");
            let short = cut(&text, max);
            prop_assert!(short.chars().count() <= max);
            if let Some(kept) = short.strip_suffix('…') {
                let kept: Vec<&str> = kept.split(' ').collect();
                prop_assert!(kept.len() < words.len());
                prop_assert_eq!(&kept[..], &words[..kept.len()]);
            } else {
                prop_assert_eq!(short, text);
            }
        }
    }
}
