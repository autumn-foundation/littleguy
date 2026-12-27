//! The two checks of the prompt coach (ADR `the-coach-checks-its-quotes`).
//!
//! The coach of zerg asks what a charter or a skill leaves out. A model
//! helps in two places, and code checks what it says in both:
//!
//! - [`quotes`] keeps a quote only when the text holds it. A model never
//!   says that an item is covered: it shows the words, or it says nothing.
//! - [`tidied`] keeps an edit only inside its limits. The edit replaces one
//!   passage. It has no more words than that passage and the answer of the
//!   owner together. It brings no number, link, name or strict word that
//!   neither of them holds.
//!
//! The limits do not prove that the meaning stays. The owner reads the edit
//! before it lands.

pub mod repeats;

use serde_json::Value;

use crate::quote::{self, MAX_QUOTE_CHARS, MIN_QUOTE_WORDS};

/// The most bytes of a text that the coach reads.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;

/// The most items of one quote request.
pub const MAX_ITEMS: usize = 8;

/// The most characters of the question of an item.
pub const MAX_ASK_CHARS: usize = 300;

/// The most characters of an answer that a tidy fits in.
pub const MAX_ANSWER_CHARS: usize = 4000;

/// The punctuation of prose that can stand right before a word.
const OPENS: &str = "'\"\u{2018}\u{201c}`*([{<>|,;:!?";

/// The punctuation of prose that can stand right after a word.
const CLOSES: &str = "'\"\u{2019}\u{201d}`*)]}<>|,;:!?.\u{2026}";

/// The words that make a rule stricter. An edit that adds one adds a rule
/// that nobody asked for.
const STRICT: [&str; 8] = [
    "always", "cannot", "don't", "must", "never", "not", "only", "without",
];

/// The quote of each item in the JSON object `reply`, in the order of `ids`.
///
/// A quote counts only when `text` holds it, and only at a size that shows
/// a copy: see [`crate::quote`].
#[must_use]
pub fn quotes(text: &str, ids: &[&str], reply: &str) -> Vec<(String, String)> {
    let Some(Value::Object(found)) = object_in(reply) else {
        return Vec::new();
    };
    ids.iter()
        .filter_map(|id| {
            let quote = quote::fold(found.get(*id)?.as_str()?);
            let fits = quote.split_whitespace().count() >= MIN_QUOTE_WORDS
                && quote.chars().count() <= MAX_QUOTE_CHARS;
            (fits && quote::occurs(&quote, &[text])).then(|| ((*id).to_owned(), quote))
        })
        .collect()
}

/// One edit of a text: `with` in the place of `replace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// The passage, as the text holds it.
    pub replace: String,
    /// The new words.
    pub with: String,
}

/// Why an edit does not count.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The reply is no edit.
    #[error("the reply holds no edit")]
    NoEdit,
    /// The text does not hold the passage exactly once.
    #[error("the text holds the passage to replace {0} times, not once")]
    NotOnce(usize),
    /// The passage starts or ends inside a word.
    #[error("the passage starts or ends inside a word")]
    InsideWord,
    /// The edit changes nothing.
    #[error("the edit changes nothing")]
    Same,
    /// The edit is too long.
    #[error("the edit has {found} words, over the {most} of the passage and the answer")]
    TooLong {
        /// The words of the edit.
        found: usize,
        /// The words of the passage and of the answer.
        most: usize,
    },
    /// The edit brings a word that the owner did not write.
    #[error("the edit brings \"{0}\", which neither the text nor the answer holds")]
    Brings(String),
    /// The edit drops a number, a link or a name of the answer.
    #[error("the edit leaves out \"{0}\" of the answer")]
    Drops(String),
}

/// The edit in the JSON object `reply` that fits `answer` into `text`.
///
/// # Errors
///
/// Returns the first limit that the edit breaks.
pub fn tidied(text: &str, answer: &str, reply: &str) -> Result<Edit, Refusal> {
    let reply = object_in(reply).ok_or(Refusal::NoEdit)?;
    let part = |name: &str| {
        reply
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .ok_or(Refusal::NoEdit)
    };
    let (replace, with) = (part("replace")?, part("with")?);
    let times = text.matches(replace).count();
    if times != 1 {
        return Err(Refusal::NotOnce(times));
    }
    if !on_word_edges(text, replace) {
        return Err(Refusal::InsideWord);
    }
    if replace == with {
        return Err(Refusal::Same);
    }
    let (found, most) = (words(with), words(replace) + words(answer));
    if found > most {
        return Err(Refusal::TooLong { found, most });
    }
    // A name can come from anywhere in the text. A strict word cannot: a
    // "never" about another rule is no reason for one here.
    let known = [tokens(text), tokens(answer)].concat();
    let near = [tokens(replace), tokens(answer)].concat();
    for token in tokens(with) {
        let held = if is_strict(&token) {
            near.iter().any(|other| other.eq_ignore_ascii_case(&token))
        } else {
            !is_literal(&token) || known.contains(&token)
        };
        if !held {
            return Err(Refusal::Brings(token));
        }
    }
    let kept = tokens(with);
    if let Some(lost) = tokens(answer)
        .into_iter()
        .find(|token| is_literal(token) && !kept.contains(token))
    {
        return Err(Refusal::Drops(lost));
    }
    Ok(Edit {
        replace: replace.to_owned(),
        with: with.to_owned(),
    })
}

/// Whether `passage` starts and ends at the edge of a word of `text`. Only
/// the punctuation of prose may touch it. Else an edit of `safe` in
/// `/safe/file` makes a new path.
fn on_word_edges(text: &str, passage: &str) -> bool {
    let Some((before, after)) = text.split_once(passage) else {
        return false;
    };
    let touches = |side: Option<&str>, marks: &str| {
        side.is_none_or(|part| part.chars().all(|c| marks.contains(c)))
    };
    touches(before.rsplit(char::is_whitespace).next(), OPENS)
        && touches(after.split(char::is_whitespace).next(), CLOSES)
}

/// The first JSON object of `reply`, when it parses.
fn object_in(reply: &str) -> Option<Value> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    serde_json::from_str(reply.get(start..=end)?).ok()
}

/// How many words `text` holds. A mark alone, such as a bullet, is none.
fn words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .count()
}

/// The words of `text`, with plain marks and no punctuation around them.
pub(crate) fn tokens(text: &str) -> Vec<String> {
    quote::fold(text)
        .split_whitespace()
        .map(bare)
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `word` without the punctuation of prose around it. Another mark at its
/// start stays, since `.env`, `../a` and `--force` are not `env`, `/a` and
/// `force`.
fn bare(word: &str) -> &str {
    let word = word.trim_start_matches(|c: char| OPENS.contains(c));
    // Dots right before a word are an ellipsis.
    let after = word.trim_start_matches('.');
    let ellipsis = word.starts_with("..") && after.starts_with(char::is_alphanumeric);
    let word = if ellipsis { after } else { word };
    let word = word.trim_end_matches(|c: char| !(c.is_alphanumeric() || "/@#%+".contains(c)));
    match word.trim_end_matches('/') {
        // The root path is a name too.
        "" => word,
        name => name,
    }
}

/// Whether `token` is a strict word, also behind a mark.
fn is_strict(token: &str) -> bool {
    let word = token.trim_matches(|c: char| !c.is_alphanumeric());
    STRICT.contains(&word.to_lowercase().as_str())
}

/// Whether `token` is a number, a link, a path, a flag, or a name of code or
/// of a tool. A word that is none of them may change.
pub(crate) fn is_literal(token: &str) -> bool {
    let inner_capital = token.chars().skip(1).any(char::is_uppercase);
    inner_capital
        || token.starts_with(['-', '$', '~'])
        || token.chars().any(char::is_numeric)
        || token.contains(['_', '/', '@', '#', '.', ':', '=', '\\', '(', '{', '['])
}

#[cfg(test)]
mod tests;
