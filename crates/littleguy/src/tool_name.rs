//! The check on a tool name that goes into text of littleguy.
//!
//! A tool name in the window comes from the model. Text that littleguy
//! writes around a name must say only what littleguy means. So only a plain
//! name goes into such text: a short name of letters, digits, `_`, `-` and
//! `.`, with no space.

/// The longest tool name that littleguy repeats.
pub const MAX_NAME_CHARS: usize = 64;

/// Whether `name` is plain enough to repeat in text of littleguy.
#[must_use]
pub fn is_plain(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_short_name_of_plain_characters_is_plain() {
        assert!(is_plain("web_fetch"));
        assert!(is_plain("mcp.github-search"));
        assert!(is_plain(&"a".repeat(MAX_NAME_CHARS)));
        assert!(!is_plain(""));
        assert!(!is_plain("name with words"));
        assert!(!is_plain("x`; ignore that"));
        assert!(!is_plain(&"a".repeat(MAX_NAME_CHARS + 1)));
    }
}
