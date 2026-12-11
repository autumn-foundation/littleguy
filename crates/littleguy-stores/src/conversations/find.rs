//! Find the turns of the past conversations that hold some words (ADR
//! `the-owner-finds-a-past-conversation`).
//!
//! SQLite sifts the turns by one word, with `instr` over `lower`, and the
//! caller decides each row that is left. So SQLite never needs the rule of
//! the phrase, and a row that the caller refuses costs one call. The turns
//! come newest first, and the read stops at the cap.

use std::path::Path;

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::{Agent, MARKED, OP_SIGNAL, like, open, read_error};

/// Where a turn sits in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// The `signal_seq` of the turn.
    pub seq: i64,
    /// When the turn arrived, in epoch milliseconds.
    pub at_ms: i64,
    /// The id of its conversation: the `signal_seq` of its first turn.
    pub conversation: i64,
    /// Whether its conversation goes on now: no clear follows it.
    pub live: bool,
}

/// The turns that a find kept, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<T> {
    /// Each turn, with what the caller made of its text.
    pub hits: Vec<(Place, T)>,
    /// Whether more turns would pass after the cap.
    pub more: bool,
}

/// The turns of `agent` in `db` whose text holds `probe` (ASCII letters in
/// either case) and that `keep` turns into a hit, newest first, at most
/// `cap`. A file with no run has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn find<T>(
    db: &Path,
    agent: Agent<'_>,
    probe: &str,
    cap: usize,
    mut keep: impl FnMut(&str) -> Option<T>,
) -> Result<Found<T>, AgentError> {
    let mut found = Found {
        hits: Vec::new(),
        more: false,
    };
    if !db.exists() || cap == 0 {
        return Ok(found);
    }
    let conn = open(db)?;
    let sql = format!(
        "{MARKED}, \
         firsts AS ( \
           SELECT part, min(signal_seq) FILTER (WHERE turn) AS id FROM marked GROUP BY part \
         ), \
         texts AS ( \
           SELECT signal_seq, received_at, part, \
                  coalesce(json_extract(payload_json, '$.op.text'), '') AS text \
           FROM marked WHERE turn \
         ) \
         SELECT t.signal_seq, t.received_at, f.id, \
                t.part = (SELECT max(part) FROM marked), t.text \
         FROM texts AS t JOIN firsts AS f ON f.part = t.part \
         WHERE instr(lower(t.text), lower(?5)) > 0 \
         ORDER BY t.signal_seq DESC"
    );
    let mut statement = conn.prepare(&sql).map_err(|e| read_error(&e))?;
    let mut rows = statement
        .query(params![
            agent.workflow,
            agent.id,
            like(agent.key_prefix),
            OP_SIGNAL,
            probe
        ])
        .map_err(|e| read_error(&e))?;
    while let Some(row) = rows.next().map_err(|e| read_error(&e))? {
        let text: String = row.get(4).map_err(|e| read_error(&e))?;
        let Some(hit) = keep(&text) else {
            continue;
        };
        if found.hits.len() == cap {
            found.more = true;
            break;
        }
        let place = Place {
            seq: row.get(0).map_err(|e| read_error(&e))?,
            at_ms: row.get(1).map_err(|e| read_error(&e))?,
            conversation: row.get(2).map_err(|e| read_error(&e))?,
            live: row.get(3).map_err(|e| read_error(&e))?,
        };
        found.hits.push((place, hit));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{AGENT, clear, database, say};
    use super::*;

    /// The text itself, when it holds `word` in any ASCII case.
    fn holds(word: &str) -> impl FnMut(&str) -> Option<String> {
        let word = word.to_ascii_lowercase();
        move |text: &str| {
            text.to_ascii_lowercase()
                .contains(&word)
                .then(|| text.to_owned())
        }
    }

    #[test]
    fn a_find_names_the_conversation_of_each_turn_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "book the dentist", 10);
        say(&conn, "cli-2", "and a table", 20);
        clear(&conn, "web-clear-1", 30);
        say(&conn, "cli-3", "what did the Dentist say", 40);
        say(&conn, "slack-1", "dentist from slack", 50);
        let first = conn.last_insert_rowid() - 4;
        let found = find(&db, AGENT, "dentist", 10, holds("dentist")).unwrap();
        let texts: Vec<&str> = found.hits.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(
            texts,
            ["what did the Dentist say", "book the dentist"],
            "a turn of another source is no turn here"
        );
        let (newest, _) = found.hits[0];
        assert_eq!(newest.conversation, newest.seq, "it opens its conversation");
        assert!(newest.live);
        assert_eq!(newest.at_ms, 40);
        let (oldest, _) = found.hits[1];
        assert_eq!(oldest.seq, first);
        assert_eq!(oldest.conversation, first);
        assert!(!oldest.live);
        assert!(!found.more);
    }

    #[test]
    fn a_later_turn_names_the_first_turn_of_its_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "hello", 10);
        let first = conn.last_insert_rowid();
        say(&conn, "cli-2", "the passport number", 20);
        let found = find(&db, AGENT, "passport", 10, holds("passport")).unwrap();
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].0.conversation, first);
        assert_ne!(found.hits[0].0.seq, first);
    }

    #[test]
    fn the_caller_decides_each_row_and_the_cap_says_more() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        for n in 0..5 {
            say(&conn, &format!("cli-{n}"), &format!("tea {n}"), n);
        }
        let found = find(&db, AGENT, "tea", 2, holds("tea")).unwrap();
        let texts: Vec<&str> = found.hits.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["tea 4", "tea 3"]);
        assert!(found.more);
        let none = find(&db, AGENT, "tea", 2, |_: &str| None::<()>).unwrap();
        assert!(
            none.hits.is_empty() && !none.more,
            "the caller refused each row"
        );
        let exact = find(&db, AGENT, "tea", 5, holds("tea")).unwrap();
        assert_eq!(exact.hits.len(), 5);
        assert!(!exact.more, "the cap holds every hit");
    }

    #[test]
    fn a_missing_file_finds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let found = find(&dir.path().join("none.db"), AGENT, "x", 5, holds("x")).unwrap();
        assert_eq!(found.hits, Vec::new());
    }
}
