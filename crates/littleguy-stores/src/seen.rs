//! The seen mark of the web chat: the point in the conversation that the
//! owner saw last.
//!
//! A turn has no time, so the mark is the count of turns that the page
//! showed, and the prints of the last few (`littleguy_core::unread`). The
//! file keeps one mark. A new mark replaces the old one, so the last page
//! to mark wins.
//!
//! The kept news holds each news turn that the owner did not see. The
//! window drops turns, but a row stays until the owner looks (ADR
//! `news-outlives-the-window`).

use std::any::Any;
use std::sync::{Arc, PoisonError};

use autumn_harvest_agent::AgentError;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Failure, SqliteStores};

/// The point in the conversation that the owner saw last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenMark {
    /// The count of turns that the page showed.
    pub turns: u64,
    /// The prints of the last turns that the page showed, oldest first.
    /// Empty with no turn.
    pub tail: Vec<u64>,
}

/// The most news rows that the store keeps. Older rows go.
pub const MAX_KEPT: i64 = 500;

/// Drops each row older than the newest `MAX_KEPT`. The scalar walks the
/// keys from the newest to the oldest row to keep, and the delete searches
/// the keys before it. With fewer rows, the scalar is `NULL` and no row
/// goes. An `id NOT IN (the newest)` scans the whole table against the
/// list instead, at each settle (`docs/sql-profiles/kept-news-trim`).
const TRIM: &str = "DELETE FROM kept_news WHERE id < \
     (SELECT id FROM kept_news ORDER BY id DESC LIMIT 1 OFFSET ?1 - 1)";

/// Whether a settle must trim the kept news.
///
/// It must when the `held` rows that it read and the `added` rows of its
/// plan pass the `cap`. Only a settle adds rows, so a store under the cap
/// stays under it when this is false. At the cap, an op with no news then
/// reads no trim (`docs/sql-profiles/kept-news-trim-skip`). The sum never
/// overflows.
#[must_use]
pub const fn must_trim(held: u64, added: u64, cap: u64) -> bool {
    // mirror-begin must_trim
    added > cap || held > cap - added
    // mirror-end must_trim
}

/// One news turn that the owner did not see yet, kept outside the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptNews {
    /// The id of the row. A newer row has a larger id.
    pub id: u64,
    /// The seen mark of the thread up to and with this turn. It finds the
    /// turn again while it stays in the window.
    pub anchor: SeenMark,
    /// The text of the turn.
    pub text: String,
}

/// The changes that one write makes to the kept news.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewsPlan {
    /// The new rows: the anchor and the text of each.
    pub keep: Vec<(SeenMark, String)>,
    /// The ids of the rows to drop.
    pub drop: Vec<u64>,
}

impl SqliteStores {
    /// Keeps `mark` as the point that the owner saw last.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn mark_seen(&self, mark: &SeenMark) -> Result<(), AgentError> {
        self.write(|tx| write_mark(tx, mark))
    }

    /// The point that the owner saw last, or `None` before the first mark.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn seen_mark(&self) -> Result<Option<SeenMark>, AgentError> {
        self.read(read_mark)
    }

    /// The kept news, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_news(&self) -> Result<Vec<KeptNews>, AgentError> {
        self.read(|conn| {
            let (rows, newest) = rows_version(conn)?;
            Ok(self.kept_of(conn, rows, newest)?.to_vec())
        })
    }

    /// Applies the plan of the kept news in one write. With `seen`, it
    /// keeps that mark first. `plan` gets the seen mark and the kept rows.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn settle_news(
        &self,
        seen: Option<&SeenMark>,
        plan: impl FnOnce(Option<&SeenMark>, &[KeptNews]) -> NewsPlan,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            if let Some(mark) = seen {
                write_mark(tx, mark)?;
            }
            let mark = read_mark(tx)?;
            let (rows, newest) = rows_version(tx)?;
            let kept = self.kept_of(tx, rows, newest)?;
            let plan = plan(mark.as_ref(), &kept);
            apply(tx, &kept, plan)
        })
    }

    /// Applies the plan of the kept news in one write, as
    /// [`SqliteStores::settle_news`] does with no mark. `plan` gets `key`,
    /// the seen mark and the kept rows, and nothing else decides it.
    ///
    /// The store keeps the key of the last keyed settle that changed
    /// nothing, and the version of the news that it read. When the key and
    /// the version are the same again, the plan changes nothing again. So
    /// the settle reads no row and runs no plan. The loop settles twice in
    /// each op, and with no tick the thread is the same both times. The
    /// read of up to 500 rows was most of the SQL of each message
    /// (`docs/sql-profiles/kept-news-settle-once`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn settle_news_keyed<K: PartialEq + Send + 'static>(
        &self,
        key: K,
        plan: impl FnOnce(&K, Option<&SeenMark>, &[KeptNews]) -> NewsPlan,
    ) -> Result<(), AgentError> {
        // The settle checks the version in its own transaction. So a key
        // that another settle kept meanwhile is still sound, and the lock
        // need not span the write.
        let before = self
            .news
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let still = self.write(|tx| {
            let version = news_version(tx)?;
            let same = before.as_ref().is_some_and(|settled| {
                settled.version.same(&version) && settled.key.downcast_ref::<K>() == Some(&key)
            });
            if same {
                return Ok(Some(version));
            }
            let kept = self.kept_of(tx, version.rows, version.newest)?;
            let plan = plan(&key, version.mark.as_ref(), &kept);
            if plan.keep.is_empty() && plan.drop.is_empty() {
                return Ok(Some(version));
            }
            apply(tx, &kept, plan)?;
            Ok(None)
        })?;
        *self.news.lock().unwrap_or_else(PoisonError::into_inner) = still.map(|version| Settled {
            key: Box::new(key),
            version,
        });
        Ok(())
    }

    /// The kept rows of the state with `rows` rows and the largest id
    /// `newest`. They come from the last read when it found the same count
    /// and the same largest id, since then the rows are the same
    /// ([`NewsVersion`]). Otherwise they come from the file, and the read
    /// replaces the last one.
    ///
    /// Each op moves the thread, so a keyed settle of each op runs its
    /// plan, though most ops keep no news. The read of up to 500 rows at
    /// each op was 91.3% of the VM steps of the sent messages at 3,200
    /// turns (`docs/sql-profiles/kept-news-read-once`).
    fn kept_of(
        &self,
        conn: &Connection,
        rows: u64,
        newest: u64,
    ) -> Result<Arc<[KeptNews]>, Failure> {
        let last = self
            .kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|read| same_rows(rows, newest, read.rows, read.newest))
            .map(|read| Arc::clone(&read.kept));
        if let Some(kept) = last {
            return Ok(kept);
        }
        let kept: Arc<[KeptNews]> = kept_rows(conn)?.into();
        // The key names the rows that the read found. So a write that
        // commits between the version and the read still leaves a sound
        // key.
        let read = Read {
            rows: u64::try_from(kept.len()).unwrap_or(u64::MAX),
            newest: kept.last().map_or(0, |row| row.id),
            kept: Arc::clone(&kept),
        };
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = Some(read);
        Ok(kept)
    }
}

/// The kept rows of the last read, with their count and their largest id.
pub(crate) struct Read {
    /// The count of the rows.
    rows: u64,
    /// The largest id of a row, or 0 with no row.
    newest: u64,
    /// The rows, oldest first.
    kept: Arc<[KeptNews]>,
}

/// The key and the version of the news of the last keyed settle that
/// changed nothing.
pub(crate) struct Settled {
    /// The key of the plan.
    key: Box<dyn Any + Send>,
    /// The version of the news that the settle read.
    version: NewsVersion,
}

/// What a plan of the kept news reads: the seen mark, and the rows, named
/// by their count and their largest id.
///
/// An id grows and never comes back (`AUTOINCREMENT`), and no write
/// changes a row. So a later state of one file with the same count and the
/// same largest id holds the same rows. Each row of the later state has an
/// id up to that largest id, so the earlier state held it. The count is the
/// same, so no row went (`formal/verus/src/news_trim.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsVersion {
    /// The seen mark, or `None` before the first mark.
    pub mark: Option<SeenMark>,
    /// The count of kept rows.
    pub rows: u64,
    /// The largest id of a kept row, or 0 with no row.
    pub newest: u64,
}

impl NewsVersion {
    /// Whether `self` and `other` name the same mark and the same rows.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        self.mark == other.mark && same_rows(self.rows, self.newest, other.rows, other.newest)
    }
}

/// Whether two states of the kept news of one file hold the same rows: the
/// one with `rows` rows and the largest id `newest`, and the one with
/// `then_rows` rows and the largest id `then_newest`.
#[must_use]
pub const fn same_rows(rows: u64, newest: u64, then_rows: u64, then_newest: u64) -> bool {
    // mirror-begin same_rows
    rows == then_rows && newest == then_newest
    // mirror-end same_rows
}

/// Drops and adds the rows of `plan`, and trims the rows to the cap when
/// the `kept` rows and the new rows can pass it.
fn apply(tx: &Connection, kept: &[KeptNews], plan: NewsPlan) -> Result<(), Failure> {
    let held = u64::try_from(kept.len()).unwrap_or(u64::MAX);
    let added = u64::try_from(plan.keep.len()).unwrap_or(u64::MAX);
    for id in plan.drop {
        tx.execute(
            "DELETE FROM kept_news WHERE id = ?1",
            params![id.cast_signed()],
        )?;
    }
    for (anchor, text) in plan.keep {
        let tail = serde_json::to_string(&anchor.tail).map_err(Failure::Json)?;
        tx.execute(
            "INSERT INTO kept_news (turns, tail, text) VALUES (?1, ?2, ?3)",
            params![anchor.turns.cast_signed(), tail, text],
        )?;
    }
    if must_trim(held, added, MAX_KEPT.cast_unsigned()) {
        tx.execute(TRIM, params![MAX_KEPT])?;
    }
    Ok(())
}

/// The version of the kept news. Each scalar is one step of the VM:
/// `count(*)` counts the rows from the pages of the table, with no loop
/// over the rows, and `max(id)` reads the last key.
fn news_version(conn: &Connection) -> Result<NewsVersion, Failure> {
    let mark = read_mark(conn)?;
    let (rows, newest) = rows_version(conn)?;
    Ok(NewsVersion { mark, rows, newest })
}

/// The count of the kept rows and their largest id, or 0 with no row.
fn rows_version(conn: &Connection) -> Result<(u64, u64), Failure> {
    let (rows, newest) = conn.query_row(
        "SELECT (SELECT count(*) FROM kept_news), (SELECT coalesce(max(id), 0) FROM kept_news)",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    )?;
    Ok((rows.cast_unsigned(), newest.cast_unsigned()))
}

/// Keeps `mark` as the one seen mark.
fn write_mark(conn: &Connection, mark: &SeenMark) -> Result<(), Failure> {
    let tail = serde_json::to_string(&mark.tail).map_err(Failure::Json)?;
    conn.execute(
        "INSERT INTO seen_marks (id, turns, tail) VALUES (1, ?1, ?2) \
         ON CONFLICT (id) DO UPDATE SET turns = excluded.turns, tail = excluded.tail",
        params![mark.turns.cast_signed(), tail],
    )?;
    Ok(())
}

/// The seen mark, or `None` before the first mark.
fn read_mark(conn: &Connection) -> Result<Option<SeenMark>, Failure> {
    let row = conn
        .query_row(
            "SELECT turns, tail FROM seen_marks WHERE id = 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    row.map(|(turns, tail)| {
        Ok(SeenMark {
            turns: turns.cast_unsigned(),
            tail: serde_json::from_str(&tail).map_err(Failure::Json)?,
        })
    })
    .transpose()
}

/// The kept news, oldest first.
fn kept_rows(conn: &Connection) -> Result<Vec<KeptNews>, Failure> {
    let mut statement = conn.prepare("SELECT id, turns, tail, text FROM kept_news ORDER BY id")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, turns, tail, text) = row?;
        Ok(KeptNews {
            id: id.cast_unsigned(),
            anchor: SeenMark {
                turns: turns.cast_unsigned(),
                tail: serde_json::from_str(&tail).map_err(Failure::Json)?,
            },
            text,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_store_has_no_mark() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.seen_mark().unwrap(), None);
    }

    #[test]
    fn a_new_mark_replaces_the_old_one() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let first = SeenMark {
            turns: 3,
            tail: vec![5, 6, 7],
        };
        stores.mark_seen(&first).unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(first));
        // A print uses all 64 bits.
        let second = SeenMark {
            turns: 1,
            tail: vec![u64::MAX],
        };
        stores.mark_seen(&second).unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(second));
        stores.mark_seen(&SeenMark::default()).unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(SeenMark::default()));
    }

    fn anchor(turns: u64) -> SeenMark {
        SeenMark {
            turns,
            tail: vec![turns],
        }
    }

    /// A plan that keeps `keep` and drops `drop`.
    fn plan(keep: &[(u64, &str)], drop: &[u64]) -> NewsPlan {
        NewsPlan {
            keep: keep
                .iter()
                .map(|(turns, text)| (anchor(*turns), String::from(*text)))
                .collect(),
            drop: drop.to_vec(),
        }
    }

    #[test]
    fn a_new_store_keeps_no_news() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.kept_news().unwrap(), []);
    }

    #[test]
    fn a_settle_keeps_and_drops_news_in_one_write() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .settle_news(None, |mark, kept| {
                assert_eq!(mark, None);
                assert_eq!(kept, []);
                plan(&[(2, "Goal 1 shipped."), (4, "Idea 2 waits.")], &[])
            })
            .unwrap();
        let kept = stores.kept_news().unwrap();
        assert_eq!(kept.len(), 2);
        assert!(kept[0].id < kept[1].id, "the oldest comes first");
        assert_eq!(kept[0].anchor, anchor(2));
        assert_eq!(kept[0].text, "Goal 1 shipped.");
        // The next plan sees the rows and drops the first.
        let first = kept[0].id;
        stores
            .settle_news(None, |_, rows| {
                assert_eq!(rows, kept.as_slice());
                plan(&[], &[first])
            })
            .unwrap();
        let left = stores.kept_news().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].text, "Idea 2 waits.");
    }

    #[test]
    fn a_settle_with_a_mark_keeps_the_mark_before_the_plan_reads_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mark = anchor(7);
        stores
            .settle_news(Some(&mark), |seen, _| {
                assert_eq!(seen, Some(&mark));
                NewsPlan::default()
            })
            .unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(mark));
    }

    #[test]
    fn the_kept_news_keeps_its_newest_rows() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let rows: Vec<(u64, String)> = (0..=MAX_KEPT.cast_unsigned())
            .map(|n| (n, n.to_string()))
            .collect();
        stores
            .settle_news(None, |_, _| NewsPlan {
                keep: rows
                    .iter()
                    .map(|(n, text)| (anchor(*n), text.clone()))
                    .collect(),
                drop: Vec::new(),
            })
            .unwrap();
        let kept = stores.kept_news().unwrap();
        assert_eq!(kept.len(), usize::try_from(MAX_KEPT).unwrap());
        assert_eq!(kept[0].text, "1", "the oldest row goes");
    }

    #[test]
    fn the_cap_counts_rows_not_ids() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .settle_news(None, |_, _| plan(&[(1, "Old news.")], &[]))
            .unwrap();
        // Many rows come and go after it, so the ids get far apart.
        for n in 0..=MAX_KEPT.cast_unsigned() {
            stores
                .settle_news(None, |_, kept| NewsPlan {
                    keep: vec![(anchor(n + 2), n.to_string())],
                    drop: kept.iter().skip(1).map(|row| row.id).collect(),
                })
                .unwrap();
        }
        let kept = stores.kept_news().unwrap();
        assert_eq!(kept.len(), 2, "no row goes");
        assert_eq!(kept[0].text, "Old news.");
    }

    /// The ids that are left after `trim` on a table with the rows of
    /// `steps`: each step adds a row, and drops the row at its pick when
    /// the pick names one, so the ids get gaps.
    fn left_after(trim: &str, steps: &[(bool, u8)], cap: i64) -> Vec<i64> {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE kept_news (id INTEGER PRIMARY KEY AUTOINCREMENT, \
             turns INTEGER NOT NULL, tail TEXT NOT NULL, text TEXT NOT NULL)",
        )
        .unwrap();
        for (drop, pick) in steps {
            conn.execute(
                "INSERT INTO kept_news (turns, tail, text) VALUES (0, '[]', '')",
                [],
            )
            .unwrap();
            if *drop {
                conn.execute(
                    "DELETE FROM kept_news WHERE id = ?1",
                    params![i64::from(*pick)],
                )
                .unwrap();
            }
        }
        conn.execute(trim, params![cap]).unwrap();
        let mut statement = conn
            .prepare("SELECT id FROM kept_news ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// A plan of the kept news that only the key `key`, the mark and the
    /// rows decide, as the plan of the loop does.
    fn keyed_plan(key: u64, mark: Option<&SeenMark>, kept: &[KeptNews]) -> NewsPlan {
        let turns = mark.map_or(0, |mark| mark.turns);
        let pick = key + turns + kept.len() as u64;
        match pick % 4 {
            0 => plan(&[(pick, "news")], &[]),
            1 => NewsPlan {
                keep: Vec::new(),
                drop: kept.first().map(|row| row.id).into_iter().collect(),
            },
            _ => NewsPlan::default(),
        }
    }

    /// One step of the keyed proptest.
    #[derive(Debug, Clone)]
    enum Step {
        /// A keyed settle of the loop with this key.
        Keyed(u64),
        /// A mark of a page.
        Mark(u64),
        /// A settle that drops the row at this place.
        Drop(usize),
    }

    fn step() -> impl proptest::strategy::Strategy<Value = Step> {
        use proptest::prelude::*;
        prop_oneof![
            4 => (0_u64..3).prop_map(Step::Keyed),
            1 => (0_u64..4).prop_map(Step::Mark),
            1 => (0_usize..6).prop_map(Step::Drop),
        ]
    }

    #[test]
    fn a_plan_that_changes_rows_keeps_no_key() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mut runs = 0;
        for _ in 0..3 {
            stores
                .settle_news_keyed(1_u8, |_, _, _| {
                    runs += 1;
                    plan(&[(1, "news")], &[])
                })
                .unwrap();
        }
        assert_eq!(runs, 3, "a plan that keeps a row runs at each settle");
        assert_eq!(stores.kept_news().unwrap().len(), 3);
    }

    #[test]
    fn a_key_of_another_type_reads_again() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mut runs = 0;
        stores
            .settle_news_keyed(1_u8, |_, _, _| {
                runs += 1;
                NewsPlan::default()
            })
            .unwrap();
        stores
            .settle_news_keyed(1_u16, |_, _, _| {
                runs += 1;
                NewsPlan::default()
            })
            .unwrap();
        stores
            .settle_news_keyed(1_u16, |_, _, _| {
                runs += 1;
                NewsPlan::default()
            })
            .unwrap();
        assert_eq!(runs, 2, "only the same key of the same type skips");
    }

    proptest::proptest! {
        /// The trim keeps the same rows as the scan of each row against the
        /// list of the newest ids: with fewer rows than the cap, at the cap,
        /// past it, and with gaps in the ids.
        #[test]
        fn the_trim_keeps_the_rows_of_the_scan(
            steps in proptest::collection::vec((proptest::bool::ANY, 0_u8..40), 0..40),
            cap in 1_i64..45,
        ) {
            let scan = "DELETE FROM kept_news WHERE id NOT IN \
                        (SELECT id FROM kept_news ORDER BY id DESC LIMIT ?1)";
            proptest::prop_assert_eq!(
                left_after(TRIM, &steps, cap),
                left_after(scan, &steps, cap)
            );
        }

        /// Keyed settles leave the same rows and the same mark as settles
        /// that read the rows each time, after each step: with marks and
        /// drops between, and plans that keep, drop or change nothing.
        #[test]
        fn the_keyed_settles_keep_the_rows_of_a_read_at_each_settle(
            steps in proptest::collection::vec(step(), 0..40),
        ) {
            let keyed = SqliteStores::open_in_memory().unwrap();
            let read = SqliteStores::open_in_memory().unwrap();
            for step in steps {
                match step {
                    Step::Keyed(key) => {
                        keyed
                            .settle_news_keyed(key, |key, mark, kept| keyed_plan(*key, mark, kept))
                            .unwrap();
                        read.settle_news(None, |mark, kept| keyed_plan(key, mark, kept))
                            .unwrap();
                    }
                    Step::Mark(turns) => {
                        keyed.mark_seen(&anchor(turns)).unwrap();
                        read.mark_seen(&anchor(turns)).unwrap();
                    }
                    Step::Drop(at) => {
                        for stores in [&keyed, &read] {
                            stores
                                .settle_news(None, |_, kept| NewsPlan {
                                    keep: Vec::new(),
                                    drop: kept.get(at).map(|row| row.id).into_iter().collect(),
                                })
                                .unwrap();
                        }
                    }
                }
                proptest::prop_assert_eq!(keyed.kept_news().unwrap(), read.kept_news().unwrap());
                proptest::prop_assert_eq!(keyed.seen_mark().unwrap(), read.seen_mark().unwrap());
            }
        }

        /// A plan sees the rows of the file at each settle, and a page sees
        /// them at each step, while the store serves the rows of its last
        /// read. The steps write through these stores and through other
        /// stores on the same file, as a fleet does. A swap drops a row and
        /// keeps a new one, so the count stays and the largest id moves.
        #[test]
        fn the_rows_of_the_last_read_are_the_rows_of_the_file(
            steps in proptest::collection::vec(
                (proptest::bool::ANY, step(), proptest::bool::ANY),
                0..40,
            ),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("memory.db");
            let stores = SqliteStores::open(&path).unwrap();
            let other = SqliteStores::open(&path).unwrap();
            // A plain connection reads the file, with no last read.
            let plain = Connection::open(&path).unwrap();
            let fresh = || kept_rows(&plain).unwrap();
            for (elsewhere, step, swap) in steps {
                let writer = if elsewhere { &other } else { &stores };
                let file = fresh();
                match step {
                    Step::Keyed(key) => {
                        writer
                            .settle_news_keyed(key, |key, mark, kept| {
                                assert_eq!(kept, file.as_slice(), "the plan sees the file");
                                keyed_plan(*key, mark, kept)
                            })
                            .unwrap();
                    }
                    Step::Mark(turns) => writer.mark_seen(&anchor(turns)).unwrap(),
                    Step::Drop(at) => {
                        writer
                            .settle_news(None, |_, kept| {
                                assert_eq!(kept, file.as_slice(), "the plan sees the file");
                                let mut plan = NewsPlan {
                                    keep: Vec::new(),
                                    drop: kept.get(at).map(|row| row.id).into_iter().collect(),
                                };
                                if swap {
                                    plan.keep.push((anchor(at as u64), String::from("swap")));
                                }
                                plan
                            })
                            .unwrap();
                    }
                }
                let file = fresh();
                proptest::prop_assert_eq!(&stores.kept_news().unwrap(), &file);
                proptest::prop_assert_eq!(&other.kept_news().unwrap(), &file);
            }
        }

        /// Two versions are the same exactly when the counts and the
        /// largest ids are equal.
        #[test]
        fn same_rows_compares_both(a: u64, b: u64, c: u64, d: u64) {
            proptest::prop_assert_eq!(same_rows(a, b, c, d), a == c && b == d);
            proptest::prop_assert!(same_rows(a, b, a, b));
        }

        /// The guard trims exactly when the rows that a settle held and the
        /// rows that it adds pass the cap, at the ends of a `u64` too.
        #[test]
        fn the_guard_trims_past_the_cap(held: u64, added: u64, cap: u64) {
            proptest::prop_assert_eq!(
                must_trim(held, added, cap),
                u128::from(held) + u128::from(added) > u128::from(cap)
            );
        }

        /// The settles keep the same rows as a list that trims after each
        /// settle: each step adds its rows, and drops the rows at its picks.
        /// The steps run under the cap, to it and past it.
        #[test]
        fn the_settles_keep_the_rows_of_a_trim_at_each_settle(
            steps in proptest::collection::vec(
                (0_usize..260, proptest::collection::vec(0_usize..600, 0..4)),
                0..6,
            ),
        ) {
            let stores = SqliteStores::open_in_memory().unwrap();
            let cap = usize::try_from(MAX_KEPT).unwrap();
            let mut model: Vec<String> = Vec::new();
            let mut next = 0_u64;
            for (added, picks) in steps {
                let texts: Vec<String> = (next..next + added as u64)
                    .map(|n| n.to_string())
                    .collect();
                next += added as u64;
                stores
                    .settle_news(None, |_, kept| {
                        let drop: Vec<u64> = picks
                            .iter()
                            .filter_map(|pick| kept.get(*pick).map(|row| row.id))
                            .collect();
                        NewsPlan {
                            keep: texts.iter().map(|text| (anchor(0), text.clone())).collect(),
                            drop,
                        }
                    })
                    .unwrap();
                let mut picked: Vec<usize> = picks.into_iter().filter(|pick| *pick < model.len()).collect();
                picked.sort_unstable();
                picked.dedup();
                for pick in picked.into_iter().rev() {
                    model.remove(pick);
                }
                model.extend(texts);
                let over = model.len().saturating_sub(cap);
                model.drain(..over);
                let kept: Vec<String> = stores
                    .kept_news()
                    .unwrap()
                    .into_iter()
                    .map(|row| row.text)
                    .collect();
                proptest::prop_assert_eq!(&kept, &model);
            }
        }
    }

    #[test]
    fn the_kept_news_lives_across_an_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        SqliteStores::open(&path)
            .unwrap()
            .settle_news(None, |_, _| plan(&[(1, "News.")], &[]))
            .unwrap();
        let kept = SqliteStores::open(&path).unwrap().kept_news().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "News.");
    }

    #[test]
    fn the_mark_lives_across_an_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let mark = SeenMark {
            turns: 9,
            tail: vec![1],
        };
        SqliteStores::open(&path).unwrap().mark_seen(&mark).unwrap();
        assert_eq!(
            SqliteStores::open(&path).unwrap().seen_mark().unwrap(),
            Some(mark)
        );
    }
}
