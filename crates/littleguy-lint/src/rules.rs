//! The checks, one module per family.

pub mod cache;
pub mod security;
pub mod structure;
pub mod tools;

use std::sync::LazyLock;

use regex::Regex;

/// A pattern of a rule. A test compiles each one, so `None` never ships.
pub type Pattern = LazyLock<Option<Regex>>;

/// A pattern of a whole template hole with one of `names` in it.
///
/// The hole must close, and only template syntax may follow the name: a
/// call, a field, a filter or a format. `{date: string}` and
/// `{date, title}` are output shapes, which never change.
pub fn hole(names: &str) -> Option<Regex> {
    // `{{ now }}`, `{{ now() | upper }}` and `<%= now %>`.
    let double = format!(
        r"(?:\$?\{{\{{-?|<%[=-]?)\s*(?:{names})(?:[.\[(][^{{}}\n]*?|\s*\|[^{{}}\n]*?)?\s*-?(?:\}}\}}|%>)"
    );
    // `${now}`, `${now(zone)}` and `${memory?.text}`. The dollar marks code,
    // so any call or field counts.
    let dollar = format!(r"\$\{{\s*(?:{names})(?:(?:\?\.|[.\[(])[^{{}}\n]*?)?\s*\}}");
    // `{now}`, `{now('UTC')}`, `{memory.text}`, `{memory['text']}`, `{now:%Y}`
    // and `{now!s}`. `{date(ISO 8601)}` is a shape, so an argument has quotes.
    let single = format!(
        r#"\{{\s*(?:{names})(?:\((?:['"][^{{}}\n]*?)?\)|\.\w[^{{}}\n]*?|\[['"\w][^{{}}\n]*?|:%[^{{}}\n]*?|![rsa])?\s*\}}"#
    );
    Regex::new(&format!("(?i)(?:{double}|{dollar}|{single})")).ok()
}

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
