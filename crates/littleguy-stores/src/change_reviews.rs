//! The reviews of the pushed branches (ADR `fresh-eyes-before-a-pr`).
//!
//! `review_change` keeps one row per review: the branch, the head that it
//! read, what `eg risk` measured, and what the reviewers found. `open_pr`
//! reads the rows to decide, and writes them into the body of the PR.
//!
//! The rows of a branch with no PR are its open rounds. The PR closes them,
//! so a later change under the same branch name starts at round 1.
//!
//! The findings are the text of a model that read the change. A read of
//! them carries the `untrusted_input` label in the tool.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension as _, Row, params};

use super::SqliteStores;

/// The most rows that the store keeps. An insert past it drops the oldest.
pub const KEEP_ROWS: i64 = 1_000;

/// A review to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChangeReview<'a> {
    /// The project.
    pub project: &'a str,
    /// The branch, `lg/<agent>/<topic>`.
    pub branch: &'a str,
    /// The head commit that the review read.
    pub head: &'a str,
    /// The fork point with the base branch.
    pub fork: &'a str,
    /// What `eg risk` measured, or why it did not, as JSON.
    pub risk: &'a str,
    /// The result of each reviewer, as a JSON array.
    pub angles: &'a str,
    /// When, in milliseconds since the epoch.
    pub at_ms: i64,
}

/// A kept review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeReview {
    /// The row id.
    pub id: i64,
    /// The project.
    pub project: String,
    /// The branch.
    pub branch: String,
    /// The head commit that the review read.
    pub head: String,
    /// The fork point with the base branch.
    pub fork: String,
    /// The round of this review on its branch, from 1.
    pub round: u32,
    /// What `eg risk` measured, or why it did not, as JSON.
    pub risk: String,
    /// The result of each reviewer, as a JSON array.
    pub angles: String,
    /// When, in milliseconds since the epoch.
    pub at_ms: i64,
    /// The PR that closed the rounds of this branch.
    pub pr_url: Option<String>,
}

const COLUMNS: &str = "id, project, branch, head, fork, round, risk, angles, at_ms, pr_url";

fn review(row: &Row<'_>) -> rusqlite::Result<ChangeReview> {
    Ok(ChangeReview {
        id: row.get(0)?,
        project: row.get(1)?,
        branch: row.get(2)?,
        head: row.get(3)?,
        fork: row.get(4)?,
        round: row.get(5)?,
        risk: row.get(6)?,
        angles: row.get(7)?,
        at_ms: row.get(8)?,
        pr_url: row.get(9)?,
    })
}

impl SqliteStores {
    /// Keeps `new` as the next round of its branch, and drops the oldest
    /// rows past [`KEEP_ROWS`]. Returns the row.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn add_change_review(&self, new: &NewChangeReview<'_>) -> Result<ChangeReview, AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO change_reviews (project, branch, head, fork, round, risk, angles, \
                 at_ms) VALUES (?1, ?2, ?3, ?4, 1 + (SELECT COUNT(*) FROM change_reviews \
                 WHERE project = ?1 AND branch = ?2 AND pr_url IS NULL), ?5, ?6, ?7)",
                params![
                    new.project,
                    new.branch,
                    new.head,
                    new.fork,
                    new.risk,
                    new.angles,
                    new.at_ms
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM change_reviews WHERE id <= ?1",
                params![id.saturating_sub(KEEP_ROWS)],
            )?;
            Ok(tx.query_row(
                &format!("SELECT {COLUMNS} FROM change_reviews WHERE id = ?1"),
                params![id],
                review,
            )?)
        })
    }

    /// The open rounds of `branch` in `project`, newest first: its reviews
    /// since its last PR.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn open_change_reviews(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<Vec<ChangeReview>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM change_reviews \
                 WHERE project = ?1 AND branch = ?2 AND pr_url IS NULL ORDER BY id DESC"
            ))?;
            let rows = statement
                .query_map(params![project, branch], review)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// The newest review of `branch` in `project`, with or without a PR.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn last_change_review(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<Option<ChangeReview>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {COLUMNS} FROM change_reviews \
                         WHERE project = ?1 AND branch = ?2 ORDER BY id DESC LIMIT 1"
                    ),
                    params![project, branch],
                    review,
                )
                .optional()?)
        })
    }

    /// Closes the open rounds of `branch` in `project`: they opened the PR
    /// at `url`. Returns how many rows changed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn close_change_reviews(
        &self,
        project: &str,
        branch: &str,
        url: &str,
    ) -> Result<usize, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE change_reviews SET pr_url = ?3 \
                 WHERE project = ?1 AND branch = ?2 AND pr_url IS NULL",
                params![project, branch, url],
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new<'a>(branch: &'a str, head: &'a str) -> NewChangeReview<'a> {
        NewChangeReview {
            project: "app",
            branch,
            head,
            fork: "f0",
            risk: "{}",
            angles: "[]",
            at_ms: 7,
        }
    }

    #[test]
    fn each_review_is_the_next_round_of_its_branch() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.last_change_review("app", "a").unwrap(), None);
        assert_eq!(stores.add_change_review(&new("a", "h1")).unwrap().round, 1);
        assert_eq!(stores.add_change_review(&new("b", "h1")).unwrap().round, 1);
        let second = stores.add_change_review(&new("a", "h2")).unwrap();
        assert_eq!(second.round, 2);
        let open = stores.open_change_reviews("app", "a").unwrap();
        assert_eq!(
            open.iter().map(|r| r.head.as_str()).collect::<Vec<_>>(),
            ["h2", "h1"]
        );
        assert_eq!(stores.last_change_review("app", "a").unwrap(), Some(second));
        assert_eq!(stores.open_change_reviews("other", "a").unwrap(), []);
    }

    #[test]
    fn a_pr_closes_the_rounds_of_its_branch_only() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.add_change_review(&new("a", "h1")).unwrap();
        stores.add_change_review(&new("a", "h2")).unwrap();
        stores.add_change_review(&new("b", "h1")).unwrap();
        assert_eq!(stores.close_change_reviews("app", "a", "u").unwrap(), 2);
        assert_eq!(stores.open_change_reviews("app", "a").unwrap(), []);
        assert_eq!(stores.open_change_reviews("app", "b").unwrap().len(), 1);
        let last = stores.last_change_review("app", "a").unwrap().unwrap();
        assert_eq!(last.pr_url.as_deref(), Some("u"));
        assert_eq!(stores.add_change_review(&new("a", "h3")).unwrap().round, 1);
    }

    #[test]
    fn the_store_drops_the_oldest_rows() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for _ in 0..=KEEP_ROWS {
            stores.add_change_review(&new("a", "h")).unwrap();
        }
        let rows = stores.open_change_reviews("app", "a").unwrap();
        assert_eq!(i64::try_from(rows.len()).unwrap(), KEEP_ROWS);
    }
}
