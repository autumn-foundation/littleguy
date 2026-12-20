//! The no-change verdicts of the agent (ADR `no-change-is-a-pass`).
//!
//! A call of `no_change_needed` that concludes keeps one row: the project,
//! the subject, the reason, each handle of evidence with whether git checked
//! it, the HEAD commit of the checkout, a short summary and the run. A later
//! branch push of the same run in the same project marks the row
//! `superseded`, so the record shows a verdict that the run took back.
//!
//! The summary is the text of the model, and it can repeat an issue. So a
//! read of these rows carries the `untrusted_input` label in the tool.

use autumn_harvest_agent::AgentError;
use rusqlite::{Row, params};

use super::SqliteStores;

/// The most rows that the store keeps. An insert past it drops the oldest.
pub const KEEP_ROWS: i64 = 2_000;

/// A verdict to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVerdict<'a> {
    /// The project.
    pub project: &'a str,
    /// The kind of the subject: `issue`, `pull`, `post` or `idea`.
    pub subject_kind: &'a str,
    /// The id of the subject.
    pub subject_id: &'a str,
    /// The reason, such as `already_fixed`.
    pub reason: &'a str,
    /// The handles, as a JSON array, each with `checked`.
    pub evidence: &'a str,
    /// The HEAD commit of the checkout when the daemon checked.
    pub head: &'a str,
    /// The summary of the model.
    pub summary: &'a str,
    /// The run that made the call.
    pub run_id: &'a str,
    /// When, in milliseconds since the epoch.
    pub at_ms: i64,
}

/// A kept verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// The row id.
    pub id: i64,
    /// The project.
    pub project: String,
    /// The kind of the subject.
    pub subject_kind: String,
    /// The id of the subject.
    pub subject_id: String,
    /// The reason.
    pub reason: String,
    /// The handles, as a JSON array.
    pub evidence: String,
    /// The HEAD commit of the checkout.
    pub head: String,
    /// The summary of the model.
    pub summary: String,
    /// The run that made the call.
    pub run_id: String,
    /// When, in milliseconds since the epoch.
    pub at_ms: i64,
    /// Whether a later push of the same run in the same project took it
    /// back.
    pub superseded: bool,
}

const COLUMNS: &str = "id, project, subject_kind, subject_id, reason, evidence, head, summary, \
                       run_id, at_ms, superseded";

fn verdict(row: &Row<'_>) -> rusqlite::Result<Verdict> {
    Ok(Verdict {
        id: row.get(0)?,
        project: row.get(1)?,
        subject_kind: row.get(2)?,
        subject_id: row.get(3)?,
        reason: row.get(4)?,
        evidence: row.get(5)?,
        head: row.get(6)?,
        summary: row.get(7)?,
        run_id: row.get(8)?,
        at_ms: row.get(9)?,
        superseded: row.get(10)?,
    })
}

impl SqliteStores {
    /// Keeps `new`, and drops the oldest rows past [`KEEP_ROWS`]. Returns
    /// the id of the new row.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn add_verdict(&self, new: &NewVerdict<'_>) -> Result<i64, AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO verdicts (project, subject_kind, subject_id, reason, evidence, \
                 head, summary, run_id, at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    new.project,
                    new.subject_kind,
                    new.subject_id,
                    new.reason,
                    new.evidence,
                    new.head,
                    new.summary,
                    new.run_id,
                    new.at_ms
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM verdicts WHERE id <= ?1",
                params![id.saturating_sub(KEEP_ROWS)],
            )?;
            Ok(id)
        })
    }

    /// The newest verdicts, newest first, at most `limit`. With `project`,
    /// only the verdicts of that project.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn verdicts(&self, project: Option<&str>, limit: u32) -> Result<Vec<Verdict>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM verdicts WHERE ?1 IS NULL OR project = ?1 \
                 ORDER BY id DESC LIMIT ?2"
            ))?;
            let rows = statement
                .query_map(params![project, limit], verdict)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// The verdicts that run `run_id` made, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn verdicts_of_run(&self, run_id: &str) -> Result<Vec<Verdict>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM verdicts WHERE run_id = ?1 ORDER BY id"
            ))?;
            let rows = statement
                .query_map(params![run_id], verdict)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Marks each verdict of run `run_id` in `project` superseded, after
    /// that run pushed a branch there. Returns how many rows changed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn supersede_verdicts(&self, run_id: &str, project: &str) -> Result<usize, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE verdicts SET superseded = 1 \
                 WHERE run_id = ?1 AND project = ?2 AND superseded = 0",
                params![run_id, project],
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new<'a>(project: &'a str, subject: &'a str, run: &'a str, at_ms: i64) -> NewVerdict<'a> {
        NewVerdict {
            project,
            subject_kind: "issue",
            subject_id: subject,
            reason: "already_fixed",
            evidence: r#"[{"commit":"1f3c9e2","checked":true}]"#,
            head: "abcdef0",
            summary: "fixed by #398",
            run_id: run,
            at_ms,
        }
    }

    #[test]
    fn a_verdict_reads_back_newest_first() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let first = stores
            .add_verdict(&new("egregore", "412", "r:1", 10))
            .unwrap();
        let second = stores.add_verdict(&new("zerg", "7", "r:2", 20)).unwrap();
        let all = stores.verdicts(None, 10).unwrap();
        assert_eq!(
            all.iter().map(|v| v.id).collect::<Vec<_>>(),
            [second, first]
        );
        assert_eq!(all[1].subject_id, "412");
        assert_eq!(all[1].head, "abcdef0");
        assert!(!all[1].superseded);
        let egregore = stores.verdicts(Some("egregore"), 10).unwrap();
        assert_eq!(egregore.len(), 1);
        assert_eq!(stores.verdicts(None, 1).unwrap().len(), 1);
    }

    #[test]
    fn a_push_of_the_same_run_and_project_supersedes() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .add_verdict(&new("egregore", "1", "r:1", 10))
            .unwrap();
        stores.add_verdict(&new("zerg", "2", "r:1", 11)).unwrap();
        stores
            .add_verdict(&new("egregore", "3", "r:2", 12))
            .unwrap();
        assert_eq!(stores.supersede_verdicts("r:1", "egregore").unwrap(), 1);
        // A second push changes nothing more.
        assert_eq!(stores.supersede_verdicts("r:1", "egregore").unwrap(), 0);
        let of_run = stores.verdicts_of_run("r:1").unwrap();
        assert_eq!(of_run.len(), 2);
        assert!(of_run[0].superseded);
        assert!(!of_run[1].superseded, "another project stands");
        assert!(!stores.verdicts_of_run("r:2").unwrap()[0].superseded);
    }

    #[test]
    fn old_rows_go_past_the_bound() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for at in 0..=KEEP_ROWS {
            stores.add_verdict(&new("p", "1", "r", at)).unwrap();
        }
        let rows: i64 = stores
            .read(|conn| Ok(conn.query_row("SELECT count(*) FROM verdicts", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(rows, KEEP_ROWS);
        assert_eq!(stores.verdicts(None, 1).unwrap()[0].at_ms, KEEP_ROWS);
    }

    #[test]
    fn a_verdict_survives_a_new_open_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lg.db");
        {
            let stores = SqliteStores::open(&path).unwrap();
            stores.add_verdict(&new("p", "1", "r", 1)).unwrap();
        }
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.verdicts(None, 5).unwrap().len(), 1);
    }
}
