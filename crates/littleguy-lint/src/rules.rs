//! The checks, one module per family.

pub mod cache;
pub mod security;
pub mod structure;
pub mod tools;

use std::sync::LazyLock;

use regex::Regex;

/// A pattern of a rule. A test compiles each one, so `None` never ships.
pub type Pattern = LazyLock<Option<Regex>>;

/// The matches of `pattern` in `text`, as byte ranges.
pub fn matches<'t>(
    pattern: &'static Pattern,
    text: &'t str,
) -> impl Iterator<Item = regex::Match<'t>> {
    pattern.iter().flat_map(move |regex| regex.find_iter(text))
}

/// Whether `pattern` is in `text`.
pub fn is_in(pattern: &'static Pattern, text: &str) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(text))
}

#[cfg(test)]
mod tests {
    /// `None` in a pattern turns its rule off, so a typo must fail here.
    #[test]
    fn each_pattern_compiles() {
        for pattern in super::cache::PATTERNS
            .iter()
            .chain(super::security::PATTERNS)
            .chain(super::structure::PATTERNS)
            .chain(super::tools::PATTERNS)
        {
            assert!(pattern.is_some());
        }
    }
}
