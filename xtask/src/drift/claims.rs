//! What the docs say of a cargo feature that the manifests do not.
//!
//! A reader picks a build from a sentence such as "Feature `oauth`, off by
//! default". When the sentence is wrong, the reader adds a flag for
//! nothing, or carries a part that the page says is not there. So this
//! check takes each mention of a feature, `x` in "the `x` feature" or
//! "Feature `x`", and looks for it in the manifests. When the rest of the
//! sentence says "on by default" or "off by default", the default set of
//! `lg` must agree. A feature that a default feature turns on is in the
//! default build, so it counts as on ([`features::defaults`]).
//!
//! The pages are the root docs files and the top pages of `docs/`. An ADR
//! and a roadmap entry are records, so they keep the defaults of their
//! day.

use std::collections::BTreeSet;
use std::path::Path;

use smop::prelude::*;

use super::keys;
use crate::features::{self, Crate};

/// The package that builds `lg`. A default in the docs is a default of it.
const LG: &str = "littleguy";

/// One mention of a feature in a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// The line of the name, from 1.
    pub line: usize,
    /// The feature.
    pub name: String,
    /// The default that the sentence gives, when it gives one.
    pub on: Option<bool>,
}

/// `text` as one line, with the line number of each byte. A `#` that
/// starts a line of a TOML comment is dropped. An empty line becomes a
/// full stop, so no sentence runs on past it.
fn flat(text: &str) -> (String, Vec<usize>) {
    let mut joined = String::new();
    let mut lines = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let words = line.trim_start_matches('#').trim();
        joined.push_str(if words.is_empty() { "." } else { words });
        joined.push(' ');
        lines.resize(joined.len(), index + 1);
    }
    (joined, lines)
}

/// The default that `rest`, the text after a mention, gives in the same
/// sentence.
fn default_in(rest: &str) -> Option<bool> {
    let sentence = rest.split(". ").next().unwrap_or(rest);
    let on = sentence.find("on by default");
    let off = sentence.find("off by default");
    match (on, off) {
        (Some(on), Some(off)) => Some(on < off),
        (Some(_), None) => Some(true),
        (None, Some(_)) => Some(false),
        (None, None) => None,
    }
}

/// Whether `word` has the shape of a feature name.
fn is_name(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Each mention of a feature in `text`.
pub fn mentions(text: &str) -> Vec<Mention> {
    let (joined, lines) = flat(text);
    let mut found = Vec::new();
    let mut start = 0;
    while let Some(open) = joined[start..].find('`').map(|at| start + at) {
        let Some(close) = joined[open + 1..].find('`').map(|at| open + 1 + at) else {
            break;
        };
        let name = &joined[open + 1..close];
        let before = joined[..open].trim_end().to_ascii_lowercase();
        let rest = &joined[close + 1..];
        let after = rest
            .strip_prefix(" feature")
            .is_some_and(|tail| !tail.starts_with(|c: char| c.is_ascii_alphanumeric()));
        if is_name(name) && (after || before.ends_with("feature")) {
            found.push(Mention {
                line: lines[open],
                name: name.to_owned(),
                on: default_in(rest),
            });
        }
        // A text that is no name can be the gap between two names, when a
        // code fence left an odd backtick. So the next search starts at the
        // closing backtick.
        start = if is_name(name) { close + 1 } else { close };
    }
    found
}

/// Each false mention in `docs`, as `path:line`, and the number of
/// mentions read.
pub fn wrong(docs: &[(String, String)], crates: &[Crate]) -> (Vec<String>, usize) {
    let known: BTreeSet<&str> = crates
        .iter()
        .flat_map(|krate| krate.features.keys().map(String::as_str))
        .collect();
    let lg = crates.iter().find(|krate| krate.name == LG);
    let built = lg.map(features::defaults).unwrap_or_default();
    let mut problems = Vec::new();
    let mut read = 0;
    for (path, text) in docs {
        for Mention { line, name, on } in mentions(text) {
            read += 1;
            if !known.contains(name.as_str()) {
                problems.push(format!("{path}:{line}: no crate has a feature `{name}`"));
                continue;
            }
            if !lg.is_some_and(|krate| krate.features.contains_key(&name)) {
                continue;
            }
            match (on, built.get(name.as_str())) {
                (Some(true), None) => problems.push(format!(
                    "{path}:{line}: `{name}` is off by default, and the page says on"
                )),
                (Some(false), Some(by)) => problems.push(format!(
                    "{path}:{line}: `{name}` is on by default, through `{by}`, \
                     and the page says off"
                )),
                _ => {}
            }
        }
    }
    (problems, read)
}

/// The problems of the repository at `root`, and the number of mentions
/// read.
///
/// # Errors
///
/// Fails when a page cannot be read or `cargo metadata` fails.
pub fn problems(root: &Path) -> Result<(Vec<String>, usize)> {
    let crates = features::workspace(root)?;
    Ok(wrong(&keys::pages_of(root)?, &crates))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn lg() -> Vec<Crate> {
        let features = [
            ("default", vec!["web", "acp"]),
            ("web", vec!["dep:url", "tools/web"]),
            ("acp", vec!["patches"]),
            ("patches", vec!["oauth"]),
            ("oauth", vec![]),
            ("camel", vec!["oauth"]),
        ];
        vec![Crate {
            name: LG.to_owned(),
            manifest: String::new(),
            features: features
                .into_iter()
                .map(|(name, items)| {
                    let items = items.into_iter().map(str::to_owned).collect();
                    (name.to_owned(), items)
                })
                .collect::<BTreeMap<_, _>>(),
            optional: BTreeSet::new(),
        }]
    }

    fn page(text: &str) -> Vec<(String, String)> {
        vec![("README.md".to_owned(), text.to_owned())]
    }

    #[test]
    fn a_mention_is_found_on_either_side_of_the_word() {
        let found = mentions("Feature `web`, on by default.\nIt needs the `camel` feature.\n");
        let expected = [("web", 1, Some(true)), ("camel", 2, None)];
        assert_eq!(found.len(), expected.len());
        for (mention, (name, line, on)) in found.iter().zip(expected) {
            assert_eq!(
                (mention.name.as_str(), mention.line, mention.on),
                (name, line, on)
            );
        }
    }

    #[test]
    fn a_sentence_that_wraps_keeps_its_default_and_ends_at_its_stop() {
        let found =
            mentions("The\n`web` feature holds it, off by\ndefault. It is on by default.\n");
        assert_eq!(found[0].on, Some(false));
        assert_eq!(found[0].line, 2);
        let found = mentions("Feature `web`\n\nThis is on by default.\n");
        assert_eq!(found[0].on, None);
    }

    #[test]
    fn a_word_that_is_no_name_is_no_mention() {
        assert_eq!(mentions("the `[web]` feature, `web` features"), Vec::new());
        assert_eq!(mentions("`web` is on by default"), Vec::new());
    }

    #[test]
    fn a_feature_that_a_default_one_turns_on_is_on() {
        let (problems, read) = wrong(
            &page("Feature `oauth`, off by default.\nFeature `camel`, off by default.\n"),
            &lg(),
        );
        assert_eq!(read, 2);
        assert_eq!(
            problems,
            vec![
                "README.md:1: `oauth` is on by default, through `acp`, and the page says off"
                    .to_owned()
            ]
        );
    }

    #[test]
    fn a_wrong_on_and_a_gone_feature_are_problems() {
        let (problems, _) = wrong(
            &page("the `camel` feature, which is on by default\nthe `relay` feature\n"),
            &lg(),
        );
        assert_eq!(
            problems,
            vec![
                "README.md:1: `camel` is off by default, and the page says on".to_owned(),
                "README.md:2: no crate has a feature `relay`".to_owned(),
            ]
        );
    }

    #[test]
    fn the_docs_give_each_feature_its_default() {
        let (problems, read) = problems(&crate::repo_root()).unwrap();
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        assert!(read > 0, "the docs mention features");
    }
}
