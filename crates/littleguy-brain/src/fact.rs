//! One memory entry as a row of the warehouse.
//!
//! Two assistants write one fact with another date, another case or another
//! order of a list. [`Row::read`] folds these away for the digest. The
//! digest finds a fact that assistants share, and it names a fact that the
//! owner evicted. So an evicted fact stays out when a later build reads it
//! again with a new date.
//!
//! The fold is careful. It keeps each sign that can change the meaning, so
//! `C` and `C++`, or `5` and `-5`, stay two facts.

use littleguy_core::{conflict, entity, fact_key, held};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The version of the rows. A build reads a backup again when its rows have
/// another version.
pub const FORMAT: u32 = 1;

/// The separator of the parts of a digest. No folded text holds it.
const SEP: char = '\u{1f}';

/// The digest of a fact: 64 lower-case hex digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Digest(String);

/// A text that is no digest.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a digest is 64 lower-case hex digits")]
pub struct BadDigest;

impl Digest {
    /// The SHA-256 of `parts`.
    fn of(parts: &[&str]) -> Self {
        let mut hash = Sha256::new();
        for (n, part) in parts.iter().enumerate() {
            if n > 0 {
                hash.update(SEP.to_string().as_bytes());
            }
            hash.update(part.as_bytes());
        }
        Self(hex(&hash.finalize()))
    }

    /// The hex digits.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Digest {
    type Error = BadDigest;

    fn try_from(text: String) -> Result<Self, BadDigest> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if text.len() == 64 && text.bytes().all(hex) {
            Ok(Self(text))
        } else {
            Err(BadDigest)
        }
    }
}

impl From<Digest> for String {
    fn from(digest: Digest) -> Self {
        digest.0
    }
}

/// `bytes` as lower-case hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// One fact of one assistant, ready for the warehouse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// What the fact states, with no date, tag or episode list.
    pub body: String,
    /// The body for a search: lower case, with no accents.
    pub folded: String,
    /// The digest of the fact.
    pub digest: Digest,
    /// The digest of its subject and relation, for a keyed fact. Two facts
    /// with one topic and two digests differ.
    pub topic: Option<Digest>,
    /// The subject, for a keyed fact.
    pub subject: Option<String>,
    /// The relation, for a keyed fact.
    pub relation: Option<String>,
}

impl Row {
    /// Reads the memory entry `entry`. `None` when it holds the outside tag
    /// or states nothing. A tagged entry comes from text that nobody of the
    /// owner wrote, so it never enters the warehouse.
    #[must_use]
    pub fn read(entry: &str) -> Option<Self> {
        if held::tagged(entry) {
            return None;
        }
        let body = conflict::body(entry);
        // The tag can also stand where no writer puts it, such as before a
        // date. A body that still holds it stays out too.
        if body.is_empty() || body.contains(held::OUTSIDE_TAG) {
            return None;
        }
        let keyed = keyed(body);
        let digest = keyed.as_ref().map_or_else(
            || Digest::of(&["text", &fold(body)]),
            |(subject, relation, object)| {
                Digest::of(&["fact", &name(subject), &fold(relation), &list(object)])
            },
        );
        Some(Self {
            body: body.to_owned(),
            folded: search_fold(body),
            digest,
            topic: keyed
                .as_ref()
                .map(|(subject, relation, _)| Digest::of(&[&name(subject), &fold(relation)])),
            subject: keyed.as_ref().map(|(subject, ..)| (*subject).to_owned()),
            relation: keyed
                .as_ref()
                .map(|(_, relation, _)| (*relation).to_owned()),
        })
    }
}

/// The subject, the relation and the object of `body`, when it is keyed.
fn keyed(body: &str) -> Option<(&str, &str, &str)> {
    let at = fact_key::key_len(body.as_bytes());
    if at == 0 {
        return None;
    }
    let (subject, relation) = body[..at].split_once('|')?;
    Some((subject.trim(), relation.trim(), body[at + 1..].trim()))
}

/// The key of the subject `subject`, or its folded text when it is no name.
fn name(subject: &str) -> String {
    entity::key(subject).unwrap_or_else(|| fold(subject))
}

/// `text` in lower case, with one space between words and no full stop at
/// its end.
fn fold(text: &str) -> String {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let text = words.join(" ");
    text.strip_suffix('.')
        .unwrap_or(&text)
        .trim_end()
        .to_owned()
}

/// The items of the object `object`, split at each `;`, folded and sorted.
fn list(object: &str) -> String {
    let mut items: Vec<String> = object
        .split(';')
        .map(fold)
        .filter(|item| !item.is_empty())
        .collect();
    items.sort();
    items.dedup();
    items.join(";")
}

/// `text` as the search compares it.
#[must_use]
pub fn search_fold(text: &str) -> String {
    entity::unaccented(&fold(text))
}

/// Words that a question holds and a fact does not. A search skips them.
const STOP_WORDS: [&str; 38] = [
    "a", "about", "an", "and", "are", "at", "be", "by", "did", "do", "does", "for", "from", "had",
    "has", "have", "how", "in", "is", "it", "know", "of", "on", "or", "our", "that", "the",
    "their", "they", "to", "was", "were", "what", "when", "where", "which", "who", "with",
];

/// The most words of one search.
pub const MAX_TERMS: usize = 16;

/// The words of the search `text`. A search of stop words only keeps them.
#[must_use]
pub fn terms(text: &str) -> Vec<String> {
    let folded = search_fold(text);
    let mut words: Vec<String> = Vec::new();
    for word in folded.split(|c: char| !c.is_alphanumeric()) {
        if !word.is_empty() && !words.iter().any(|each| each == word) {
            words.push(word.to_owned());
        }
    }
    let mut kept: Vec<String> = words
        .iter()
        .filter(|word| !STOP_WORDS.contains(&word.as_str()))
        .cloned()
        .collect();
    if kept.is_empty() {
        kept = words;
    }
    kept.truncate(MAX_TERMS);
    kept
}

#[cfg(test)]
mod tests;
