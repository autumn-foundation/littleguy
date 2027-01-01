//! What each reflex did, and the switch of the owner (ADR
//! `a-reflex-answers-a-move`).
//!
//! A reflex adds a short text to the result of a call. In some ops it is
//! held back: it matches, but stays silent. This log keeps one row for each
//! op that a reflex met: whether it was held back, what it added, and how
//! often the thing came later that the text should make needless. The
//! difference between the two groups says whether the text changes
//! anything.
//!
//! A row holds no text of a call and no text of the reflex.

use autumn_harvest_agent::AgentError;
use littleguy_core::reflex_verdict::{Arms, Switch};
use rusqlite::{Connection, OptionalExtension as _, params};

use super::SqliteStores;

/// The most rows that the log keeps. Older rows go.
pub const MAX_ROWS: i64 = 20_000;

/// An op counts in a verdict this long after its first match. A younger op
/// can still run, so the expected thing can still come.
pub const SETTLE_MS: i64 = 60 * 60 * 1000;

/// One text of a reflex, said or held back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said<'a> {
    /// When, in epoch milliseconds.
    pub at_ms: i64,
    /// The name of the reflex.
    pub reflex: &'a str,
    /// The version of its text. A new version starts a new measure.
    pub version: u32,
    /// The run of the op.
    pub run: &'a str,
    /// Whether the op is held back.
    pub held: bool,
    /// The characters that the result got. Zero when held back.
    pub chars: usize,
}

/// What the log says about a reflex.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Standing {
    /// The position of its switch.
    pub switch: Switch,
    /// Its settled ops, by arm. An op did the expected thing when the
    /// needless thing never came.
    pub arms: Arms,
    /// The ops that are too young to count.
    pub young: u64,
    /// The characters that it added, in every op of the log.
    pub chars: u64,
}

/// The texts that one run got so far, held back or not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Texts {
    /// The texts of this reflex.
    pub own: u32,
    /// The texts of every reflex.
    pub all: u32,
}

impl SqliteStores {
    /// The standing of `version` of `reflex` at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn reflex_standing(
        &self,
        reflex: &str,
        version: u32,
        now_ms: i64,
    ) -> Result<Standing, AgentError> {
        self.read(|conn| Ok(standing(conn, reflex, version, now_ms)?))
    }

    /// The switch of `reflex`, with the texts that `run` got so far.
    ///
    /// It reads the rows of `run` only. [`Self::reflex_in_run`] also counts
    /// each op that the reflex met, so a caller takes it only for a verdict.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn reflex_so_far(
        &self,
        reflex: &str,
        version: u32,
        run: &str,
    ) -> Result<(Switch, Texts), AgentError> {
        self.read(|conn| {
            Ok((
                switch_of(conn, reflex)?,
                texts_of(conn, reflex, version, run)?,
            ))
        })
    }

    /// The standing of `version` of `reflex`, with the texts that `run` got
    /// so far.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn reflex_in_run(
        &self,
        reflex: &str,
        version: u32,
        run: &str,
        now_ms: i64,
    ) -> Result<(Standing, Texts), AgentError> {
        self.read(|conn| {
            let texts = texts_of(conn, reflex, version, run)?;
            Ok((standing(conn, reflex, version, now_ms)?, texts))
        })
    }

    /// Records one text, and keeps the newest [`MAX_ROWS`] ops.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_reflex(&self, said: &Said<'_>) -> Result<(), AgentError> {
        self.write(|tx| {
            let chars = i64::try_from(said.chars).unwrap_or(i64::MAX);
            // An upsert takes a new id even when it only updates. The trim
            // counts ids, so it would then keep fewer ops.
            let known = tx.execute(
                "UPDATE reflex_log SET chars = chars + ?4, texts = texts + 1 \
                 WHERE run = ?1 AND reflex = ?2 AND version = ?3",
                params![said.run, said.reflex, said.version, chars],
            )?;
            if known > 0 {
                return Ok(());
            }
            tx.execute(
                "INSERT INTO reflex_log (at_ms, reflex, version, run, held, chars, texts) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                params![
                    said.at_ms,
                    said.reflex,
                    said.version,
                    said.run,
                    said.held,
                    chars
                ],
            )?;
            tx.execute(
                "DELETE FROM reflex_log WHERE id <= (SELECT MAX(id) FROM reflex_log) - ?1",
                params![MAX_ROWS],
            )?;
            Ok(())
        })
    }

    /// Records that the thing came in `run` which `reflex` should make
    /// needless. It counts only after a text, so a run with no row gets
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn reflex_came_later(&self, reflex: &str, run: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE reflex_log SET later = later + 1 WHERE run = ?1 AND reflex = ?2",
                params![run, reflex],
            )?;
            Ok(())
        })
    }

    /// Turns the switch of `reflex` to `switch`.
    ///
    /// [`Switch::On`] starts its measure again from zero. With
    /// [`Switch::Kept`] no op is held back, so its rows would compare two
    /// different times.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn set_reflex(&self, reflex: &str, switch: Switch) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO reflex_switches (reflex, position) VALUES (?1, ?2) \
                 ON CONFLICT (reflex) DO UPDATE SET position = excluded.position",
                params![reflex, switch.word()],
            )?;
            if switch == Switch::On {
                tx.execute("DELETE FROM reflex_log WHERE reflex = ?1", params![reflex])?;
            }
            Ok(())
        })
    }
}

/// The texts that `run` got so far, of `version` of `reflex` and of each
/// reflex.
fn texts_of(conn: &Connection, reflex: &str, version: u32, run: &str) -> rusqlite::Result<Texts> {
    conn.prepare_cached(
        "SELECT coalesce(sum(texts) FILTER (WHERE reflex = ?2 AND version = ?3), 0), \
                coalesce(sum(texts), 0) \
         FROM reflex_log WHERE run = ?1",
    )?
    .query_row(params![run, reflex, version], |row| {
        Ok(Texts {
            own: row.get(0)?,
            all: row.get(1)?,
        })
    })
}

/// The position of the switch of `reflex`.
fn switch_of(conn: &Connection, reflex: &str) -> rusqlite::Result<Switch> {
    let word: Option<String> = conn
        .prepare_cached("SELECT position FROM reflex_switches WHERE reflex = ?1")?
        .query_row(params![reflex], |row| row.get(0))
        .optional()?;
    Ok(word
        .and_then(|word| Switch::of_word(&word))
        .unwrap_or_default())
}

/// The standing of `version` of `reflex` at `now_ms`.
fn standing(
    conn: &Connection,
    reflex: &str,
    version: u32,
    now_ms: i64,
) -> rusqlite::Result<Standing> {
    let settled = now_ms.saturating_sub(SETTLE_MS);
    let mut standing = Standing {
        switch: switch_of(conn, reflex)?,
        ..Standing::default()
    };
    let mut statement = conn.prepare(
        "SELECT held, at_ms <= ?3 AS settled, count(*), sum(later = 0), sum(chars) \
         FROM reflex_log WHERE reflex = ?1 AND version = ?2 GROUP BY held, settled",
    )?;
    let mut rows = statement.query(params![reflex, version, settled])?;
    while let Some(row) = rows.next()? {
        let (ops, did) = (count(row.get(2)?), count(row.get(3)?));
        standing.chars += count(row.get(4)?);
        match (row.get(1)?, row.get(0)?) {
            (false, _) => standing.young += ops,
            (true, false) => (standing.arms.shown, standing.arms.shown_did) = (ops, did),
            (true, true) => (standing.arms.held, standing.arms.held_did) = (ops, did),
        }
    }
    Ok(standing)
}

/// A SQLite count, which is never negative.
fn count(n: i64) -> u64 {
    u64::try_from(n).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn said(run: &str, held: bool, chars: usize) -> Said<'_> {
        Said {
            at_ms: 1_000,
            reflex: "index",
            version: 1,
            run,
            held,
            chars,
        }
    }

    #[test]
    fn each_op_counts_once_in_its_arm_when_it_settled() {
        let stores = SqliteStores::open_in_memory().unwrap();
        // A search before the first text counts for nobody.
        stores.reflex_came_later("index", "a").unwrap();
        for text in [
            said("a", false, 40),
            said("a", false, 2),
            said("b", false, 8),
            said("c", true, 0),
        ] {
            stores.record_reflex(&text).unwrap();
        }
        stores.reflex_came_later("index", "b").unwrap();
        stores.reflex_came_later("index", "b").unwrap();
        stores.reflex_came_later("other", "a").unwrap();

        let young = stores.reflex_standing("index", 1, 2_000).unwrap();
        assert_eq!(young.arms, Arms::default());
        assert_eq!((young.young, young.chars), (3, 50));

        let settled = 1_000 + SETTLE_MS;
        let (standing, texts) = stores.reflex_in_run("index", 1, "a", settled).unwrap();
        assert_eq!(texts, Texts { own: 2, all: 2 });
        assert_eq!(standing.young, 0);
        assert_eq!(
            standing.arms,
            Arms {
                shown: 2,
                shown_did: 1,
                held: 1,
                held_did: 1
            }
        );
        // A new text starts a new measure.
        let (next, texts) = stores.reflex_in_run("index", 2, "a", settled).unwrap();
        assert_eq!(next, Standing::default());
        assert_eq!(texts, Texts { own: 0, all: 2 });
    }

    #[test]
    fn a_measure_starts_from_zero_and_the_other_positions_keep_the_rows() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.record_reflex(&said("a", false, 40)).unwrap();
        for switch in [Switch::Off, Switch::Kept] {
            stores.set_reflex("index", switch).unwrap();
            let standing = stores.reflex_standing("index", 1, 2_000).unwrap();
            assert_eq!((standing.switch, standing.young), (switch, 1));
        }
        stores.set_reflex("index", Switch::On).unwrap();
        let standing = stores.reflex_standing("index", 1, 2_000).unwrap();
        assert_eq!(standing, Standing::default());
    }

    #[test]
    fn a_second_text_takes_no_id() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for run in ["a", "a", "a", "b"] {
            stores.record_reflex(&said(run, false, 1)).unwrap();
        }
        let last: i64 = stores
            .read(
                |conn| Ok(conn.query_row("SELECT max(id) FROM reflex_log", [], |row| row.get(0))?),
            )
            .unwrap();
        assert_eq!(last, 2);
    }

    #[test]
    fn the_log_keeps_the_newest_ops() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.record_reflex(&said("old", false, 1)).unwrap();
        stores
            .write(|tx| {
                tx.execute(
                    "UPDATE reflex_log SET id = -?1 WHERE run = 'old'",
                    params![MAX_ROWS],
                )?;
                Ok(())
            })
            .unwrap();
        stores.record_reflex(&said("new", false, 1)).unwrap();
        let texts = |run| stores.reflex_in_run("index", 1, run, 0).unwrap().1.own;
        assert_eq!((texts("old"), texts("new")), (0, 1));
    }
}
