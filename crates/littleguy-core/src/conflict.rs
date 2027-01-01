//! The conflict kernel of a memory fact (ADR
//! `a-fact-ends-what-it-makes-false`).
//!
//! A new fact can make an older entry false with no shared key. The check
//! after each pass asks a model, but only for an entry over the similarity
//! floor: this is the repair-only gate. A fact with the outside tag never
//! ends an entry that has no tag. Each pass checks a bounded batch of the
//! backlog, and a fact that fails [`MAX_ERRORS`] times in a row leaves it.
//!
//! `formal/verus/src/conflict_gate.rs` proves the gate. Each body between
//! the mirror markers matches the proof.
//!
//! The date helpers keep one shape for each entry:
//! `<text> (YYYY-MM-DD) [outside] [episodes: ...]`, where the tag and the
//! episode list are there only when the entry has them. So a dated fact
//! still ends with `]`, and its key does not change.

/// The most errors in a row on one fact. Then its check ends, and the
/// daemon logs the fact.
pub const MAX_ERRORS: u32 = 3;

/// The most candidates that one check shows the model.
pub const MAX_CANDIDATES: usize = 5;

/// The similarity floor of a candidate, by default, in thousandths.
pub const DEFAULT_FLOOR_PERMILLE: u16 = 550;

/// The most facts of the backlog that one pass checks, by default.
pub const DEFAULT_CHECKS: u32 = 20;

/// The start of the episode list of a fact.
const EPISODES: &str = " [episodes: ";

/// The outside tag (ADR `outside-text-is-held-apart`).
const TAG: &str = " [outside]";

/// Whether a check makes a model call: only with a candidate over the
/// floor. `over_floor` counts those candidates.
#[must_use]
pub const fn needs_call(over_floor: u64) -> bool {
    // mirror-begin needs_call
    over_floor > 0
    // mirror-end needs_call
}

/// Whether a new fact may end an old entry. A fact with the outside tag
/// ends only an entry with the tag too. Otherwise the end waits for the
/// owner.
#[must_use]
pub const fn may_end(new_tagged: bool, old_tagged: bool) -> bool {
    // mirror-begin may_end
    !new_tagged || old_tagged
    // mirror-end may_end
}

/// How many facts of a backlog of `backlog` one pass checks, with the
/// bound `checks`.
#[must_use]
pub const fn batch(backlog: u64, checks: u64) -> u64 {
    // mirror-begin batch
    if backlog < checks { backlog } else { checks }
    // mirror-end batch
}

/// Whether a fact with `errors` errors in a row leaves the backlog.
#[must_use]
pub const fn retires(errors: u32) -> bool {
    // mirror-begin retires
    errors >= 3
    // mirror-end retires
}

/// Where the episode list ` [episodes: <id>, ...]` of `entry` starts, or
/// `None`. The list is the end of the entry, and no `[` or `]` is in it.
/// So text after a list is never read as a list, and the outside tag
/// after such text stays a tag.
pub(crate) fn episodes_at(entry: &str) -> Option<usize> {
    let at = entry.rfind(EPISODES)?;
    let list = entry[at + EPISODES.len()..].strip_suffix(']')?;
    (!list.contains(['[', ']'])).then_some(at)
}

/// `entry` split into its text, its outside tag and its episode list.
pub(crate) fn split(entry: &str) -> (&str, &str, &str) {
    let (head, episodes) = episodes_at(entry).map_or((entry, ""), |at| entry.split_at(at));
    head.strip_suffix(TAG)
        .map_or((head, "", episodes), |text| (text, TAG, episodes))
}

/// What `entry` states: its text with no date, no outside tag and no
/// episode list.
#[must_use]
pub fn body(entry: &str) -> &str {
    let (text, _, _) = split(entry);
    text[..text.len() - date_len(text)].trim()
}

/// The length of the date at the end of `text`, ` (YYYY-MM-DD)`, or 0.
pub(crate) fn date_len(text: &str) -> usize {
    const LEN: usize = 13;
    let bytes = text.as_bytes();
    if bytes.len() < LEN {
        return 0;
    }
    let tail = &bytes[bytes.len() - LEN..];
    let digits = [2, 3, 4, 5, 7, 8, 10, 11];
    let shaped = tail[0] == b' '
        && tail[1] == b'('
        && tail[6] == b'-'
        && tail[9] == b'-'
        && tail[LEN - 1] == b')'
        && digits.iter().all(|&i| tail[i].is_ascii_digit());
    if shaped { LEN } else { 0 }
}

/// The date of `entry`, `YYYY-MM-DD`, when it has one.
#[must_use]
pub fn date_of(entry: &str) -> Option<&str> {
    let (text, _, _) = split(entry);
    let len = date_len(text);
    (len > 0).then(|| &text[text.len() - len + 2..text.len() - 1])
}

/// Add the write date to new text, before any tag and episode list.
/// A date already in the text belongs to the entry. Only a stored entry
/// has a write stamp, which [`without_date`] removes once.
#[must_use]
pub fn with_date(entry: &str, date: &str) -> String {
    let (text, tag, episodes) = split(entry);
    format!("{text} ({date}){tag}{episodes}")
}

/// `entry` with no date, for a comparison of the text alone.
#[must_use]
pub fn without_date(entry: &str) -> String {
    let (text, tag, episodes) = split(entry);
    let text = &text[..text.len() - date_len(text)];
    format!("{text}{tag}{episodes}")
}

/// The candidates that the answer of the model names, as places from 0,
/// for `count` candidates `c1` to `cN`. The model answers with a JSON list
/// such as `["c2"]`, or `[]`. `None` when the answer is no such list.
#[must_use]
pub fn named(answer: &str, count: usize) -> Option<Vec<usize>> {
    let start = answer.find('[')?;
    let end = answer.rfind(']')?;
    let list: Vec<String> = serde_json::from_str(answer.get(start..=end)?).ok()?;
    let mut places = Vec::new();
    for id in list {
        let n: usize = id.trim().strip_prefix('c')?.parse().ok()?;
        if n == 0 || n > count {
            return None;
        }
        if !places.contains(&(n - 1)) {
            places.push(n - 1);
        }
    }
    Some(places)
}

/// The share of the words of the shorter text that the other holds too.
///
/// It is from 0 to 1. A word is a run of letters and digits, folded to lower
/// case, of three or more characters. The SQLite store ranks by it.
#[must_use]
pub fn word_overlap(a: &str, b: &str) -> f64 {
    let words = |text: &str| -> std::collections::BTreeSet<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| word.chars().count() >= 3)
            .map(str::to_lowercase)
            .collect()
    };
    let (a, b) = (words(&without_date(a)), words(&without_date(b)));
    let shorter = a.len().min(b.len());
    if shorter == 0 {
        return 0.0;
    }
    let shared = a.intersection(&b).count();
    f64::from(u32::try_from(shared).unwrap_or(u32::MAX))
        / f64::from(u32::try_from(shorter).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests;
