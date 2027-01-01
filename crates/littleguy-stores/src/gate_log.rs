//! The load log of the context gate (ADR `a-gate-picks-the-context`).
//!
//! A skill that sits in the library and a skill that a run reads look the
//! same from outside. This log tells them apart. After each message op,
//! the daemon writes one row for each piece that the gate named or that
//! the run loaded: when, the routing fingerprint, the kind, the name, the
//! probability of the gate, and whether the gate named it and the run
//! loaded it. The daemon writes the rows with or without a gate, so the
//! load rate shows before a gate runs. A tick that read its plans writes
//! its rows too, with no message (ADR `a-tick-asks-the-gate-too`).
//!
//! A row holds no message text.

use std::collections::{HashMap, HashSet};

use autumn_harvest_agent::AgentError;
use littleguy_core::MessageId;
use rusqlite::params;

use super::SqliteStores;

/// The most rows that the log keeps. Older rows go.
pub const MAX_ROWS: i64 = 20_000;

/// One piece of one op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    /// When the op ended, in epoch milliseconds.
    pub at_ms: i64,
    /// The routing fingerprint of the op. `off` with no gate.
    pub fingerprint: String,
    /// `skill` or `tool`.
    pub kind: String,
    /// The name of the piece.
    pub name: String,
    /// The probability of the gate, in thousandths, when it asked.
    pub p: Option<u16>,
    /// Whether the gate line named the piece.
    pub routed: bool,
    /// Whether the run loaded the piece.
    pub loaded: bool,
    /// The id of the message of the op. `None` in a row from before version
    /// 48, and for a piece that no message op asked about.
    pub message: Option<MessageId>,
}

/// The counts of one piece under one fingerprint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadStats {
    /// The routing fingerprint.
    pub fingerprint: String,
    /// `skill` or `tool`.
    pub kind: String,
    /// The name of the piece.
    pub name: String,
    /// The ops whose gate line named it.
    pub routed: u64,
    /// The ops that loaded it.
    pub loaded: u64,
    /// The ops whose gate line named it and that loaded it.
    pub routed_and_loaded: u64,
}

impl SqliteStores {
    /// Records the rows of one op, and keeps the newest [`MAX_ROWS`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_loads(&self, loads: &[Load]) -> Result<(), AgentError> {
        if loads.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            for load in loads {
                tx.execute(
                    "INSERT INTO gate_log (at_ms, fingerprint, kind, name, p, routed, loaded, \
                     message) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        load.at_ms,
                        load.fingerprint,
                        load.kind,
                        load.name,
                        load.p,
                        load.routed,
                        load.loaded,
                        load.message.as_ref().map(MessageId::as_str)
                    ],
                )?;
            }
            tx.execute(
                "DELETE FROM gate_log WHERE id <= (SELECT MAX(id) FROM gate_log) - ?1",
                params![MAX_ROWS],
            )?;
            Ok(())
        })
    }

    /// The counts of each piece at or after `since_ms`, newest fingerprint
    /// first, then the pieces with the most loads. At most `top` rows.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn load_stats(&self, since_ms: i64, top: u32) -> Result<Vec<LoadStats>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT fingerprint, kind, name, sum(routed), sum(loaded), \
                 sum(routed AND loaded), max(at_ms) AS last FROM gate_log \
                 WHERE at_ms >= ?1 GROUP BY fingerprint, kind, name \
                 ORDER BY max(max(at_ms)) OVER (PARTITION BY fingerprint) DESC, \
                 fingerprint, sum(loaded) DESC, sum(routed) DESC, kind, name LIMIT ?2",
            )?;
            let rows = statement.query_map(params![since_ms, top], |row| {
                Ok(LoadStats {
                    fingerprint: row.get(0)?,
                    kind: row.get(1)?,
                    name: row.get(2)?,
                    routed: count(row.get(3)?),
                    loaded: count(row.get(4)?),
                    routed_and_loaded: count(row.get(5)?),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The loads of each skill at or after `since_ms`, by name: the ops
    /// that loaded it, the ops whose gate line named it, and the newest
    /// op that loaded it (ADR `the-owner-sees-which-skills-earn-their-place`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_uses(&self, since_ms: i64) -> Result<Vec<SkillUse>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT name, sum(loaded), sum(routed), max(CASE WHEN loaded THEN at_ms END) \
                 FROM gate_log WHERE at_ms >= ?1 AND kind = 'skill' GROUP BY name ORDER BY name",
            )?;
            let rows = statement.query_map(params![since_ms], |row| {
                Ok(SkillUse {
                    name: row.get(0)?,
                    loaded: count(row.get(1)?),
                    named: count(row.get(2)?),
                    last_loaded_ms: row.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The ids of the messages whose op loaded the skill `name`, after
    /// `after_ms`, newest first. A row from before version 48 has none.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_load_messages(
        &self,
        name: &str,
        after_ms: i64,
    ) -> Result<Vec<MessageId>, AgentError> {
        let mut messages = self.skill_loads_after(&[(name, after_ms)])?;
        Ok(messages.pop().unwrap_or_default())
    }

    /// The messages of [`Self::skill_load_messages`] for each skill of
    /// `skills`, each after its own time, in the order of `skills`.
    ///
    /// One statement walks the log once, from the oldest of the times. The
    /// nightly look asks for each kept skill. A skill that no op loads never
    /// gets a look, so a statement for each skill walked the whole log for
    /// each of those (ADR `sql-profiling`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_loads_after(
        &self,
        skills: &[(&str, i64)],
    ) -> Result<Vec<Vec<MessageId>>, AgentError> {
        let Some(oldest) = skills.iter().map(|&(_, after_ms)| after_ms).min() else {
            return Ok(Vec::new());
        };
        let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
        for (place, &(name, _)) in skills.iter().enumerate() {
            places.entry(name).or_default().push(place);
        }
        // Each load of a skill of `skills`, with the place of the skill.
        let mut loads: Vec<(i64, usize, String)> = self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, name, at_ms, message FROM gate_log WHERE at_ms > ?1 \
                 AND kind = 'skill' AND loaded AND message IS NOT NULL",
            )?;
            let mut rows = statement.query(params![oldest])?;
            let mut loads = Vec::new();
            while let Some(row) = rows.next()? {
                let name = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
                let at_ms: i64 = row.get(2)?;
                for &place in places.get(name).into_iter().flatten() {
                    if at_ms > skills[place].1 {
                        loads.push((row.get(0)?, place, row.get(3)?));
                    }
                }
            }
            Ok(loads)
        })?;
        // The ids give the order: two ops can end in one millisecond.
        loads.sort_unstable_by_key(|&(id, ..)| std::cmp::Reverse(id));
        let mut messages = vec![Vec::new(); skills.len()];
        let mut seen: HashSet<(usize, &str)> = HashSet::new();
        for (_, place, message) in &loads {
            if seen.insert((*place, message))
                && let Ok(message) = MessageId::new(message.clone())
            {
                messages[*place].push(message);
            }
        }
        Ok(messages)
    }

    /// How far back the log reaches: its rows and the time of its oldest
    /// row. The log keeps the newest [`MAX_ROWS`] rows, so a full log
    /// whose oldest row is in a window lost the older rows of it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn gate_log_reach(&self) -> Result<Reach, AgentError> {
        self.read(|conn| {
            // The ids rise with no gap, and a trim removes the lowest. So
            // the two ends of the ids give the rows with no scan.
            let reach = conn.query_row(
                "SELECT at_ms, (SELECT max(id) FROM gate_log) - id + 1 FROM gate_log \
                 WHERE id = (SELECT min(id) FROM gate_log)",
                [],
                |row| {
                    Ok(Reach {
                        oldest_ms: row.get(0)?,
                        rows: count(row.get(1)?),
                    })
                },
            );
            match reach {
                Ok(reach) => Ok(reach),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(Reach::default()),
                Err(error) => Err(error.into()),
            }
        })
    }
}

/// The loads of one skill in a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillUse {
    /// The name of the skill.
    pub name: String,
    /// The ops that loaded it.
    pub loaded: u64,
    /// The ops whose gate line named it.
    pub named: u64,
    /// The newest op that loaded it, in epoch milliseconds.
    pub last_loaded_ms: Option<i64>,
}

/// How far back the log reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reach {
    /// The rows of the log.
    pub rows: u64,
    /// The time of its oldest row, in epoch milliseconds. `None` for an
    /// empty log.
    pub oldest_ms: Option<i64>,
}

/// A SQLite count, which is never negative.
fn count(n: i64) -> u64 {
    u64::try_from(n).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(at_ms: i64, fingerprint: &str, name: &str, routed: bool, loaded: bool) -> Load {
        Load {
            at_ms,
            fingerprint: fingerprint.to_owned(),
            kind: String::from("skill"),
            name: name.to_owned(),
            p: routed.then_some(900),
            routed,
            loaded,
            message: loaded.then(|| MessageId::new(format!("m{at_ms}")).unwrap()),
        }
    }

    #[test]
    fn the_messages_that_loaded_a_skill_come_newest_first() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mut old = load(6, "off", "triage", false, true);
        old.message = None;
        let mut tool = load(12, "off", "triage", false, true);
        tool.kind = String::from("tool");
        stores
            .record_loads(&[
                load(5, "off", "triage", false, true),
                old,
                load(7, "off", "triage", true, true),
                load(7, "off", "refund", true, true),
                load(8, "off", "triage", true, false),
                load(9, "off", "triage", false, true),
                tool,
            ])
            .unwrap();
        assert_eq!(
            stores.skill_load_messages("triage", 5).unwrap(),
            ["m9", "m7"].map(|id| MessageId::new(id).unwrap())
        );
    }

    /// The read before the one walk: a statement for the skill `name`.
    fn one_skill(stores: &SqliteStores, name: &str, after_ms: i64) -> Vec<MessageId> {
        let read = stores.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT message FROM gate_log WHERE at_ms > ?2 AND kind = 'skill' \
                 AND name = ?1 AND loaded AND message IS NOT NULL \
                 GROUP BY message ORDER BY max(id) DESC",
            )?;
            let rows = statement.query_map(params![name, after_ms], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        });
        read.unwrap()
            .into_iter()
            .filter_map(|id| MessageId::new(id).ok())
            .collect()
    }

    proptest::proptest! {
        /// Each row is `(time, kind, name, loaded, message)`. The times rise
        /// and fall, messages repeat, and some rows have none.
        #[test]
        fn one_walk_answers_as_a_statement_for_each_skill(
            rows in proptest::collection::vec(
                (0_i64..12, 0_u8..4, 0_u8..4, 0_u8..4, 0_u8..8), 0..60,
            ),
            after in proptest::collection::vec((0_u8..5, -1_i64..13), 0..6),
        ) {
            let stores = SqliteStores::open_in_memory().unwrap();
            let loads: Vec<Load> = rows
                .iter()
                .map(|&(at_ms, kind, name, loaded, message)| Load {
                    kind: String::from(if kind == 0 { "tool" } else { "skill" }),
                    message: (message > 0).then(|| MessageId::new(format!("m{message}")).unwrap()),
                    ..load(at_ms, "off", &format!("s{name}"), false, loaded > 0)
                })
                .collect();
            stores.record_loads(&loads).unwrap();
            let names: Vec<(String, i64)> = after
                .iter()
                .map(|&(name, after_ms)| (format!("s{name}"), after_ms))
                .collect();
            let skills: Vec<(&str, i64)> =
                names.iter().map(|(name, after_ms)| (name.as_str(), *after_ms)).collect();
            let each: Vec<Vec<MessageId>> = skills
                .iter()
                .map(|&(name, after_ms)| one_skill(&stores, name, after_ms))
                .collect();
            proptest::prop_assert_eq!(stores.skill_loads_after(&skills).unwrap(), each);
        }
    }

    #[test]
    fn stats_count_each_piece_per_fingerprint_newest_first() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_loads(&[
                load(5, "old", "triage", true, false),
                load(10, "off", "triage", false, true),
                load(11, "jev-a", "triage", true, true),
                load(12, "jev-a", "triage", true, false),
                load(12, "jev-a", "refund", false, true),
                load(13, "jev-b", "triage", true, true),
            ])
            .unwrap();
        let stats = stores.load_stats(10, 10).unwrap();
        let rows: Vec<(&str, &str, u64, u64, u64)> = stats
            .iter()
            .map(|s| {
                (
                    s.fingerprint.as_str(),
                    s.name.as_str(),
                    s.routed,
                    s.loaded,
                    s.routed_and_loaded,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("jev-b", "triage", 1, 1, 1),
                ("jev-a", "triage", 2, 1, 1),
                ("jev-a", "refund", 0, 1, 0),
                ("off", "triage", 0, 1, 0),
            ]
        );
        assert_eq!(stores.load_stats(10, 1).unwrap().len(), 1);
    }

    #[test]
    fn no_rows_write_nothing() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.record_loads(&[]).unwrap();
        assert_eq!(stores.load_stats(0, 5).unwrap(), Vec::new());
    }

    #[test]
    fn skill_uses_count_the_skills_of_the_window_by_name() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mut tool = load(12, "off", "web_fetch", false, true);
        tool.kind = String::from("tool");
        stores
            .record_loads(&[
                load(5, "off", "triage", false, true),
                load(10, "off", "triage", false, true),
                load(11, "jev-a", "triage", true, false),
                load(14, "jev-a", "triage", true, true),
                load(15, "jev-a", "refund", true, false),
                tool,
            ])
            .unwrap();
        let uses = stores.skill_uses(10).unwrap();
        assert_eq!(
            uses,
            vec![
                SkillUse {
                    name: String::from("refund"),
                    loaded: 0,
                    named: 1,
                    last_loaded_ms: None,
                },
                SkillUse {
                    name: String::from("triage"),
                    loaded: 2,
                    named: 2,
                    last_loaded_ms: Some(14),
                },
            ]
        );
        assert_eq!(
            stores.gate_log_reach().unwrap(),
            Reach {
                rows: 6,
                oldest_ms: Some(5)
            }
        );
    }

    #[test]
    fn an_empty_log_reaches_nowhere() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.skill_uses(0).unwrap(), Vec::new());
        assert_eq!(stores.gate_log_reach().unwrap(), Reach::default());
    }

    #[test]
    fn the_log_keeps_its_size() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let rows: Vec<Load> = (0..=MAX_ROWS)
            .map(|n| load(n, "f", "a", true, true))
            .collect();
        stores.record_loads(&rows).unwrap();
        let stats = stores.load_stats(0, 5).unwrap();
        assert_eq!(stats[0].routed, u64::try_from(MAX_ROWS).unwrap());
        let reach = stores.gate_log_reach().unwrap();
        assert_eq!(reach.rows, u64::try_from(MAX_ROWS).unwrap());
        assert_eq!(reach.oldest_ms, Some(1), "the trim took the oldest row");
    }
}
