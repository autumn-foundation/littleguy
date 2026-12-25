//! The log of the ticks that ran: heartbeats, briefs, reflections and
//! booked wakes (ADR 0025).
//!
//! The assistant runs every op inside one long-lived run, so its run log
//! shows no tick. The daemon writes one row here for each tick that it saw
//! end: what kind of tick, when it was due, when the daemon saw it end, and
//! how it went. A row holds no message text.

use autumn_harvest_agent::AgentError;
use rusqlite::{Connection, params};

use super::SqliteStores;

/// The newest rows that the log keeps, of any kind. Older rows go, except the
/// newest [`MAX_BRIEFS`] briefs.
///
/// A tick trims only the rows that it pushes past this count. A file that
/// holds more, as after a lower value here, is level after its next brief.
pub const MAX_TICKS: i64 = 500;

/// The most briefs that the log keeps. A heartbeat every half hour fills
/// [`MAX_TICKS`] in about ten days, and the brief wait reads up to ninety
/// days of briefs (ADR `the-brief-meets-the-owner`).
pub const MAX_BRIEFS: i64 = 500;

/// The `kind` of a brief.
pub const BRIEF: &str = "brief";

/// One tick that ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tick {
    /// `heartbeat`, `brief`, `reflection` or `follow-up`.
    pub kind: String,
    /// When it was due, in epoch milliseconds.
    pub due_ms: i64,
    /// When the daemon saw it end, in epoch milliseconds.
    pub seen_ms: i64,
    /// How it went, in a few words.
    pub outcome: String,
}

/// Deletes the rows that the new row pushed past the newest ticks, except a
/// brief. `?1` is the id of the new row, `?2` is how many ids stay, and `?3`
/// is [`BRIEF`].
///
/// The last tick trimmed the log too, so each older row is a brief that
/// stays. The delete starts after those rows and reads none of them. The
/// bound follows the last id before the new row, so a gap in the ids leaves
/// no row behind.
const TRIM_EDGE: &str = "DELETE FROM tick_log
     WHERE id > (SELECT MAX(id) FROM tick_log WHERE id < ?1) - ?2
         AND id <= ?1 - ?2 AND kind <> ?3";

/// Deletes every row older than the newest ids, except the briefs. `?1` is
/// how many ids stay, and `?2` is [`BRIEF`]. It walks each old brief.
const TRIM_WALK: &str = "DELETE FROM tick_log
     WHERE id <= (SELECT MAX(id) FROM tick_log) - ?1 AND kind <> ?2";

/// Deletes the briefs older than the newest ones. `?1` is [`BRIEF`], and
/// `?2` is how many stay. It counts the briefs from the newest one, so it
/// reads each brief that stays.
const TRIM_BRIEFS: &str = "DELETE FROM tick_log
     WHERE kind = ?1 AND id <= (
         SELECT id FROM tick_log WHERE kind = ?1
         ORDER BY id DESC LIMIT 1 OFFSET ?2
     )";

/// Trims the log after the new row `id` of `kind`: the newest `ticks` ids
/// stay, and the newest `briefs` briefs.
///
/// A brief comes about once a day, and it alone can pass the cap of the
/// briefs. So the brief pays for the reads of the whole log, and each other
/// tick only moves the edge.
fn trim(conn: &Connection, id: i64, kind: &str, ticks: i64, briefs: i64) -> rusqlite::Result<()> {
    if kind == BRIEF {
        conn.execute(TRIM_WALK, params![ticks, BRIEF])?;
        conn.execute(TRIM_BRIEFS, params![BRIEF, briefs])?;
    } else {
        conn.execute(TRIM_EDGE, params![id, ticks, BRIEF])?;
    }
    Ok(())
}

impl SqliteStores {
    /// Records one tick. The log keeps the newest [`MAX_TICKS`] ticks, and
    /// the newest [`MAX_BRIEFS`] briefs also when they are older.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_tick(&self, tick: &Tick) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO tick_log (kind, due_ms, seen_ms, outcome) VALUES (?1, ?2, ?3, ?4)",
                params![tick.kind, tick.due_ms, tick.seen_ms, tick.outcome],
            )?;
            trim(
                tx,
                tx.last_insert_rowid(),
                &tick.kind,
                MAX_TICKS,
                MAX_BRIEFS,
            )?;
            Ok(())
        })
    }

    /// The newest `limit` ticks, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn recent_ticks(&self, limit: u32) -> Result<Vec<Tick>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT kind, due_ms, seen_ms, outcome FROM tick_log ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                Ok(Tick {
                    kind: row.get(0)?,
                    due_ms: row.get(1)?,
                    seen_ms: row.get(2)?,
                    outcome: row.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// When each brief that the log keeps was due, in epoch milliseconds,
    /// newest first. At most [`MAX_BRIEFS`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn briefs_due(&self) -> Result<Vec<i64>, AgentError> {
        self.read(|conn| {
            let mut statement =
                conn.prepare("SELECT due_ms FROM tick_log WHERE kind = ?1 ORDER BY id DESC")?;
            let rows = statement.query_map(params![BRIEF], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(n: i64) -> Tick {
        Tick {
            kind: String::from("heartbeat"),
            due_ms: n,
            seen_ms: n + 1,
            outcome: format!("ran {n}"),
        }
    }

    #[test]
    fn the_newest_ticks_come_first_and_the_log_keeps_its_size() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in 0..=MAX_TICKS {
            stores.record_tick(&tick(n)).unwrap();
        }
        let recent = stores.recent_ticks(3).unwrap();
        assert_eq!(recent[0], tick(MAX_TICKS));
        assert_eq!(recent[2], tick(MAX_TICKS - 2));
        let all = stores.recent_ticks(u32::MAX).unwrap();
        assert_eq!(all.len(), usize::try_from(MAX_TICKS).unwrap());
        assert_eq!(all.last().unwrap(), &tick(1), "the oldest row went");
    }

    #[test]
    fn a_brief_outlives_the_heartbeats_after_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let brief = |n: i64| Tick {
            kind: String::from(BRIEF),
            ..tick(n)
        };
        stores.record_tick(&brief(0)).unwrap();
        for n in 1..=MAX_TICKS {
            stores.record_tick(&tick(n)).unwrap();
        }
        assert_eq!(stores.briefs_due().unwrap(), [0]);
        // The newest rows are the same as with no old brief.
        let limit = u32::try_from(MAX_TICKS).unwrap();
        let recent = stores.recent_ticks(limit).unwrap();
        assert_eq!(recent.last().unwrap(), &tick(1));
        // The briefs have their own bound.
        for n in 1..=MAX_BRIEFS {
            stores.record_tick(&brief(n)).unwrap();
        }
        let due = stores.briefs_due().unwrap();
        assert_eq!(due.len(), usize::try_from(MAX_BRIEFS).unwrap());
        assert_eq!((due[0], due.last()), (MAX_BRIEFS, Some(&1)));
    }

    /// The trim that reads the whole log after each tick. It is the oracle
    /// of [`trim`].
    fn trim_by_walk(conn: &Connection, ticks: i64, briefs: i64) {
        conn.execute(TRIM_WALK, params![ticks, BRIEF]).unwrap();
        conn.execute(TRIM_BRIEFS, params![BRIEF, briefs]).unwrap();
    }

    /// The kinds of the property test. Some sort before the brief, some
    /// after it, and some only look like one.
    const KINDS: [&str; 7] = [
        "brief",
        "heartbeat",
        "follow-up",
        "",
        "Brief",
        "brie",
        "briefs",
    ];

    /// An empty tick log, as the store makes it.
    fn log() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tick_log (id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL);
             CREATE INDEX tick_log_kind ON tick_log (kind);",
        )
        .unwrap();
        conn
    }

    /// Adds a row of `kind`, `gap` ids after the next one, and answers its id.
    fn add(conn: &Connection, kind: &str, gap: i64) -> i64 {
        conn.execute(
            "INSERT INTO tick_log (id, kind)
             SELECT COALESCE(MAX(id), 0) + 1 + ?2, ?1 FROM tick_log",
            params![kind, gap],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    /// Each row of the log, oldest first.
    fn rows(conn: &Connection) -> Vec<(i64, String)> {
        conn.prepare("SELECT id, kind FROM tick_log ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    proptest::proptest! {
        /// From an empty log, each tick leaves the rows that the walk
        /// leaves, also when the ids have gaps.
        #[test]
        fn the_trim_keeps_the_rows_of_the_walk(
            steps in proptest::collection::vec((0..KINDS.len(), 0_i64..4), 1..60),
            ticks in 1_i64..8,
            briefs in 0_i64..5,
        ) {
            let (new, old) = (log(), log());
            for (kind, gap) in steps {
                let kind = KINDS[kind];
                let id = add(&new, kind, gap);
                add(&old, kind, gap);
                trim(&new, id, kind, ticks, briefs).unwrap();
                trim_by_walk(&old, ticks, briefs);
                proptest::prop_assert_eq!(rows(&new), rows(&old));
            }
        }

        /// From a log that holds too many rows, the next brief leaves the
        /// rows that the walk leaves.
        #[test]
        fn a_log_past_its_caps_is_level_after_the_next_brief(
            start in proptest::collection::vec((0..KINDS.len(), 0_i64..4), 0..40),
            kinds in proptest::collection::vec(1..KINDS.len(), 0..6),
            ticks in 1_i64..8,
            briefs in 0_i64..5,
        ) {
            let (new, old) = (log(), log());
            for (kind, gap) in start {
                add(&new, KINDS[kind], gap);
                add(&old, KINDS[kind], gap);
            }
            for kind in kinds.into_iter().map(|kind| KINDS[kind]).chain([BRIEF]) {
                let id = add(&new, kind, 0);
                add(&old, kind, 0);
                trim(&new, id, kind, ticks, briefs).unwrap();
                trim_by_walk(&old, ticks, briefs);
            }
            proptest::prop_assert_eq!(rows(&new), rows(&old));
        }
    }
}
