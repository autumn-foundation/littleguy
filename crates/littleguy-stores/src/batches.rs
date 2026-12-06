//! The batches that unattended model calls sent (ADR
//! `unhurried-turns-go-by-batch`).
//!
//! The engine retries a model call that yields, and a restart runs it
//! again. Each attempt finds the batch of the first one here, by the digest
//! of its request, so it waits for that batch and never pays twice. A row
//! holds the digest, the batch id, the time and the outcome. It holds no
//! text of the request.

use autumn_harvest_agent::AgentError;
use littleguy_core::batch_wait::{BatchBook, Booked, Outcome};
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// How long a row stays, in milliseconds: two days. A call waits 25
/// minutes at most, so an older row only counts outcomes.
pub const KEEP_MS: i64 = 2 * 86_400_000;

/// The count of the batched calls of a time span.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BatchCounts {
    /// Calls that wait for their batch.
    pub waiting: u32,
    /// Calls that took the answer of their batch.
    pub taken: u32,
    /// Calls that went live after they sent a batch.
    pub live: u32,
}

impl SqliteStores {
    /// The count of the batched calls sent at or after `since_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn batch_counts(&self, since_ms: i64) -> Result<BatchCounts, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT outcome, count(*) FROM model_batches WHERE at_ms >= ?1 GROUP BY outcome",
            )?;
            let rows = statement.query_map(params![since_ms], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut counts = BatchCounts::default();
            for row in rows {
                let (outcome, count) = row?;
                let count = u32::try_from(count).unwrap_or(u32::MAX);
                match outcome.as_str() {
                    "taken" => counts.taken = count,
                    "live" => counts.live = count,
                    _ => counts.waiting = counts.waiting.saturating_add(count),
                }
            }
            Ok(counts)
        })
    }
}

impl BatchBook for SqliteStores {
    fn batch_of(&self, key: &str) -> Result<Option<Booked>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT batch_id, at_ms FROM model_batches WHERE key = ?1",
                    params![key],
                    |row| {
                        Ok(Booked {
                            batch_id: row.get(0)?,
                            at_ms: row.get(1)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    fn book_batch(&self, key: &str, booked: &Booked) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM model_batches WHERE at_ms < ?1",
                params![booked.at_ms.saturating_sub(KEEP_MS)],
            )?;
            tx.execute(
                "INSERT INTO model_batches (key, batch_id, at_ms, outcome) VALUES (?1, ?2, ?3, 'waiting') \
                 ON CONFLICT (key) DO UPDATE SET batch_id = excluded.batch_id, \
                 at_ms = excluded.at_ms, outcome = 'waiting'",
                params![key, booked.batch_id, booked.at_ms],
            )?;
            Ok(())
        })
    }

    fn note_outcome(&self, key: &str, outcome: Outcome) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE model_batches SET outcome = ?2 WHERE key = ?1",
                params![key, outcome.as_str()],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn booked(id: &str, at_ms: i64) -> Booked {
        Booked {
            batch_id: id.to_owned(),
            at_ms,
        }
    }

    #[test]
    fn a_retry_finds_the_batch_of_its_first_attempt() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.batch_of("k1").unwrap(), None);
        stores.book_batch("k1", &booked("batch_1", 1_000)).unwrap();
        assert_eq!(
            stores.batch_of("k1").unwrap(),
            Some(booked("batch_1", 1_000))
        );
        assert_eq!(stores.batch_of("k2").unwrap(), None);
    }

    #[test]
    fn outcomes_are_counted_from_a_time() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.book_batch("a", &booked("b_a", 1_000)).unwrap();
        stores.book_batch("b", &booked("b_b", 2_000)).unwrap();
        stores.book_batch("c", &booked("b_c", 3_000)).unwrap();
        stores.note_outcome("a", Outcome::Taken).unwrap();
        stores.note_outcome("b", Outcome::Live).unwrap();
        assert_eq!(
            stores.batch_counts(0).unwrap(),
            BatchCounts {
                waiting: 1,
                taken: 1,
                live: 1
            }
        );
        assert_eq!(
            stores.batch_counts(2_000).unwrap(),
            BatchCounts {
                waiting: 1,
                taken: 0,
                live: 1
            }
        );
    }

    #[test]
    fn a_row_older_than_two_days_goes_at_the_next_booking() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.book_batch("old", &booked("b_old", 0)).unwrap();
        stores
            .book_batch("new", &booked("b_new", KEEP_MS + 1))
            .unwrap();
        assert_eq!(stores.batch_of("old").unwrap(), None);
        assert!(stores.batch_of("new").unwrap().is_some());
    }

    #[test]
    fn a_new_booking_of_a_key_waits_again() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.book_batch("k", &booked("b_1", 1_000)).unwrap();
        stores.note_outcome("k", Outcome::Live).unwrap();
        stores.book_batch("k", &booked("b_2", 2_000)).unwrap();
        assert_eq!(stores.batch_of("k").unwrap(), Some(booked("b_2", 2_000)));
        assert_eq!(stores.batch_counts(0).unwrap().waiting, 1);
    }
}
