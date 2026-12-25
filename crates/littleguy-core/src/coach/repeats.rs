//! The check of the repeated corrections (ADR `a-correction-given-three-times`).
//!
//! A model reads the messages of the owner and names a correction that
//! comes back, with one line for the standing text. [`repeats`] keeps it
//! only when code can show it:
//!
//! - It quotes at least [`MIN_TIMES`] different messages of the owner, and
//!   each message holds its quote.
//! - Its line is one short line that the standing text does not hold. It
//!   brings no number, link or name that the cited messages lack, and no
//!   strict word when the quotes hold none.
//! - The owner did not set it aside, or gave it again since.
//!
//! The check does not prove that the messages say the same thing. The owner
//! reads the quotes before the line lands.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{is_literal, is_strict, object_in, tokens};
use crate::quote::{self, MAX_QUOTE_CHARS, MIN_QUOTE_WORDS};

/// The fewest messages that make a correction a repeat.
pub const MIN_TIMES: usize = 3;

/// The most repeats of one answer.
pub const MAX_REPEATS: usize = 3;

/// The most messages that one repeat names, the newest ones.
pub const MAX_SAID: usize = 10;

/// The most characters of the line for the standing text.
pub const MAX_LINE_CHARS: usize = 240;

/// The most messages that the model reads, the newest ones.
pub const MAX_READ: usize = 150;

/// The most characters of one message that the model reads. A correction is
/// short, and a long message is mostly a paste.
pub const MAX_READ_CHARS: usize = 400;

/// The most repeats that a request can say the owner set aside.
pub const MAX_ASIDE: usize = 200;

/// One message of the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// When it arrived, in epoch milliseconds.
    pub at_ms: i64,
    /// Its text, as the model reads it.
    pub text: String,
}

/// The words of one message that give the correction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    /// When the message arrived, in epoch milliseconds.
    pub at_ms: i64,
    /// The words. The message holds them, up to white space and the form of
    /// quotation marks and dashes.
    pub quote: String,
}

/// A correction that the owner gave at least [`MIN_TIMES`] times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repeat {
    /// One line for the standing text.
    pub line: String,
    /// The messages that give it, newest first.
    pub said: Vec<Said>,
}

/// A repeat that the owner set aside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aside {
    /// When each of its messages arrived, in epoch milliseconds.
    pub said_ms: Vec<i64>,
    /// When the owner set it aside, in epoch milliseconds.
    pub at_ms: i64,
}

impl Aside {
    /// Whether this hides `repeat`: they share a message, and the owner did
    /// not give the correction again since.
    fn hides(&self, repeat: &Repeat) -> bool {
        repeat
            .said
            .iter()
            .any(|said| self.said_ms.contains(&said.at_ms))
            && repeat.said.iter().all(|said| said.at_ms <= self.at_ms)
    }
}

/// `text` as the model reads it: at most [`MAX_READ_CHARS`] characters.
#[must_use]
pub fn clipped(text: &str) -> String {
    text.trim().chars().take(MAX_READ_CHARS).collect()
}

/// The repeats in the JSON object `reply` that pass the check, at most
/// [`MAX_REPEATS`]. The reply names a message by its place in `messages`,
/// from 1. `text` is the standing text.
#[must_use]
pub fn repeats(text: &str, messages: &[Message], aside: &[Aside], reply: &str) -> Vec<Repeat> {
    let reply = object_in(reply).unwrap_or_default();
    let offered = reply.get("repeats").and_then(Value::as_array);
    let mut kept: Vec<Repeat> = Vec::new();
    for offer in offered.into_iter().flatten() {
        let Some(repeat) = checked(text, messages, offer) else {
            continue;
        };
        // One correction in two wordings cites the same messages.
        let twice = kept.iter().any(|other| {
            repeat
                .said
                .iter()
                .all(|said| other.said.iter().any(|same| same.at_ms == said.at_ms))
        });
        if !twice && !aside.iter().any(|aside| aside.hides(&repeat)) {
            kept.push(repeat);
        }
        if kept.len() == MAX_REPEATS {
            break;
        }
    }
    kept
}

/// The repeat of one `offer`, when its line and enough quotes pass.
fn checked(text: &str, messages: &[Message], offer: &Value) -> Option<Repeat> {
    let line = offer.get("line")?.as_str()?.trim();
    if line.is_empty()
        || line.contains(['\n', '\r'])
        || line.chars().count() > MAX_LINE_CHARS
        || quote::occurs(&quote::fold(line), &[text])
    {
        return None;
    }
    let mut places = BTreeSet::new();
    let mut found: Vec<(&Message, String)> = Vec::new();
    for said in offer.get("messages")?.as_array()? {
        let place = said.get("id").and_then(Value::as_u64);
        let words = said.get("quote").and_then(Value::as_str);
        let (Some(place), Some(words)) = (place, words) else {
            continue;
        };
        let message = usize::try_from(place)
            .ok()
            .and_then(|place| place.checked_sub(1))
            .and_then(|at| messages.get(at));
        if let Some(message) = message
            && let Some(words) = quoted(&message.text, words)
            && places.insert(place)
        {
            found.push((message, words));
        }
    }
    if found.len() < MIN_TIMES || !adds_nothing(line, &found) {
        return None;
    }
    let mut said: Vec<Said> = found
        .into_iter()
        .map(|(message, quote)| Said {
            at_ms: message.at_ms,
            quote,
        })
        .collect();
    said.sort_by_key(|said| std::cmp::Reverse(said.at_ms));
    said.truncate(MAX_SAID);
    Some(Repeat {
        line: line.to_owned(),
        said,
    })
}

/// `words` as a quote of `message`, when the message holds them. A quote
/// under [`MIN_QUOTE_WORDS`] shows no copy, except when it is the whole
/// message, such as "Too long".
fn quoted(message: &str, words: &str) -> Option<String> {
    let words = quote::fold(words);
    let long = words.split_whitespace().count() >= MIN_QUOTE_WORDS;
    let whole = !words.is_empty() && words == quote::fold(message);
    ((long || whole)
        && words.chars().count() <= MAX_QUOTE_CHARS
        && quote::occurs(&words, &[message]))
    .then_some(words)
}

/// Whether each number, link and name of `line` is in the messages of
/// `found`, and whether a strict word in it has one in their quotes.
fn adds_nothing(line: &str, found: &[(&Message, String)]) -> bool {
    let known: BTreeSet<String> = found
        .iter()
        .flat_map(|(message, _)| tokens(&message.text))
        .collect();
    let strict = found
        .iter()
        .flat_map(|(_, quote)| tokens(quote))
        .any(|word| is_strict(&word));
    tokens(line).iter().all(|word| {
        if is_strict(word) {
            strict
        } else {
            !is_literal(word) || known.contains(word)
        }
    })
}

#[cfg(test)]
mod tests;
