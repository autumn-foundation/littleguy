//! The reads of the skills listing that bring the parts of every item at
//! once (ADR `sql-profiling`).
//!
//! Each view of the goals, skills, patches and scripts tabs reads the
//! listing. A read per skill, per draft and per eval run makes its count
//! of statements grow with the library. Each read here takes the items as
//! a JSON array and runs one statement for all of them. It answers what
//! the read of each item alone answers: [`SqliteStores::draft_eval_run`],
//! [`SqliteStores::eval_run_trials`], [`SqliteStores::draft_vet`],
//! [`SqliteStores::kept_vet`], [`SqliteStores::accepted_skill_vet`] and
//! [`SqliteStores::accepted_skill_drafts`].

use std::collections::HashMap;
use std::hash::Hash;

use autumn_harvest_agent::AgentError;
use rusqlite::{Row, params};
use serde::Serialize;

use super::SqliteStores;
use crate::skill_drafts::{DRAFT_COLUMNS, SkillDraft, draft_of};
use crate::skill_evals::{EvalRun, RUN_COLUMNS, TRIAL_COLUMNS, Trial, run_of, trial_of};
use crate::skill_vets::{COLUMNS as VET_COLUMNS, SKILL, Vet, vet_of};

impl SqliteStores {
    /// The rows of `sql` for `items`, as `read` takes each one. `sql` reads
    /// the items as the JSON array `?1`. No items run no statement.
    fn rows_of<I: Serialize, T>(
        &self,
        items: &[I],
        sql: &str,
        read: impl Fn(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, AgentError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|conn| {
            let array = serde_json::to_string(items)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            let mut statement = conn.prepare_cached(sql)?;
            let rows = statement.query_map(params![array], |row| read(row))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The newest run of each draft of `drafts` that is not superseded, by
    /// draft. A draft with no such run has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn draft_eval_runs(&self, drafts: &[i64]) -> Result<HashMap<i64, EvalRun>, AgentError> {
        let runs = self.rows_of(
            drafts,
            &format!(
                "SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE id IN (\
                   SELECT (SELECT r.id FROM skill_eval_runs AS r WHERE r.draft = j.value \
                           AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) \
                   FROM json_each(?1) AS j)"
            ),
            run_of,
        )?;
        Ok(runs
            .into_iter()
            .filter_map(|run| Some((run.draft?, run)))
            .collect())
    }

    /// The trials of each run of `runs`, in the order of
    /// [`Self::eval_run_trials`], by run. A run with no trials has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn trials_of_runs(&self, runs: &[i64]) -> Result<HashMap<i64, Vec<Trial>>, AgentError> {
        let trials = self.rows_of(
            runs,
            &format!(
                "SELECT {TRIAL_COLUMNS}, run FROM skill_trials \
                 WHERE run IN (SELECT value FROM json_each(?1)) \
                 ORDER BY run, case_no, arm, id"
            ),
            |row| Ok((row.get("run")?, trial_of(row)?)),
        )?;
        Ok(grouped(trials))
    }

    /// The newest vet of each skill draft of `drafts`, by draft. A draft
    /// with no vet has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_draft_vets(&self, drafts: &[i64]) -> Result<HashMap<i64, Vet>, AgentError> {
        let vets = self.rows_of(
            drafts,
            &format!(
                "SELECT {VET_COLUMNS} FROM skill_vets WHERE id IN (\
                   SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = '{SKILL}' \
                           AND v.draft = j.value ORDER BY v.id DESC LIMIT 1) \
                   FROM json_each(?1) AS j)"
            ),
            vet_of,
        )?;
        Ok(vets
            .into_iter()
            .filter_map(|vet| Some((vet.draft?, vet)))
            .collect())
    }

    /// The vet of each kept skill text of `kept`, a list of a name and a
    /// digest, by name. It is the vet that [`Self::kept_vet`] answers for a
    /// text with no recorded draft. A name is in the list once.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_skill_vets(
        &self,
        kept: &[(String, String)],
    ) -> Result<HashMap<String, Vet>, AgentError> {
        let vets = self.rows_of(
            kept,
            &format!(
                "SELECT {VET_COLUMNS} FROM skill_vets WHERE id IN (\
                   SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = '{SKILL}' \
                           AND v.name = j.value ->> 0 AND v.digest = j.value ->> 1 \
                           AND (v.draft IS NULL OR EXISTS (SELECT 1 FROM skill_drafts AS d \
                             WHERE d.id = v.draft AND d.status = 'accepted')) \
                           ORDER BY v.id DESC LIMIT 1) \
                   FROM json_each(?1) AS j)"
            ),
            vet_of,
        )?;
        Ok(vets
            .into_iter()
            .map(|vet| (vet.name.clone(), vet))
            .collect())
    }

    /// The newest vet of an accepted draft of each skill of `names`, by
    /// name, as [`Self::accepted_skill_vet`] answers it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_skill_vets(&self, names: &[&str]) -> Result<HashMap<String, Vet>, AgentError> {
        let vets = self.rows_of(
            names,
            &format!(
                "SELECT {VET_COLUMNS} FROM skill_vets WHERE id IN (\
                   SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = '{SKILL}' \
                           AND v.name = j.value AND EXISTS (SELECT 1 FROM skill_drafts AS d \
                             WHERE d.id = v.draft AND d.status = 'accepted') \
                           ORDER BY v.id DESC LIMIT 1) \
                   FROM json_each(?1) AS j)"
            ),
            vet_of,
        )?;
        Ok(vets
            .into_iter()
            .map(|vet| (vet.name.clone(), vet))
            .collect())
    }

    /// Every accepted draft of each skill of `names`, newest id first, by
    /// name, as [`Self::accepted_skill_drafts`] answers them. A name with
    /// none has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_drafts_of(
        &self,
        names: &[&str],
    ) -> Result<HashMap<String, Vec<SkillDraft>>, AgentError> {
        // The index on the status and the name gives the ids of a name in
        // rising order. So the statement reads them in that order with no
        // sort, and the lists turn here.
        let drafts = self.rows_of(
            names,
            &format!(
                "SELECT {DRAFT_COLUMNS} FROM skill_drafts WHERE status = 'accepted' \
                 AND name IN (SELECT value FROM json_each(?1)) ORDER BY name, id"
            ),
            draft_of,
        )?;
        let mut found = grouped(drafts.into_iter().map(|draft| (draft.name.clone(), draft)));
        for drafts in found.values_mut() {
            drafts.reverse();
        }
        Ok(found)
    }
}

/// The values of `pairs` by key, each list in the order of `pairs`.
fn grouped<K: Eq + Hash, V>(pairs: impl IntoIterator<Item = (K, V)>) -> HashMap<K, Vec<V>> {
    let mut found: HashMap<K, Vec<V>> = HashMap::new();
    for (key, value) in pairs {
        found.entry(key).or_default().push(value);
    }
    found
}

#[cfg(test)]
mod tests;
