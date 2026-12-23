//! The reads of the scripts listing that bring the parts of every script
//! and every draft at once (ADR `sql-profiling`).
//!
//! One view of a goals, skills, patches or scripts tab reads the listing
//! twice: once for the page, and once for the chains of the skills. A read
//! per script and per draft makes its count of statements grow with the
//! library. Each read here runs one statement for all of them. It answers
//! what the read of each item alone answers:
//! [`SqliteStores::script_exit_codes`],
//! [`SqliteStores::kept_script_draft`], `draft_vet` and `kept_vet`.

use std::collections::{BTreeSet, HashMap};

use autumn_harvest_agent::AgentError;
#[cfg(feature = "skills")]
use rusqlite::params;

use super::SqliteStores;
use super::scripts::exit_code;
#[cfg(feature = "skills")]
use super::skill_vets::{COLUMNS as VET_COLUMNS, SCRIPT, Vet, vet_of};

impl SqliteStores {
    /// The exit codes of each kept script that declares a usage, by name,
    /// as [`Self::script_exit_codes`] answers them since its accept. A
    /// script with none has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_script_exit_codes(&self) -> Result<HashMap<String, BTreeSet<i32>>, AgentError> {
        self.read(|conn| {
            // The log keeps few rows, so a repeated outcome goes here and
            // not in a sort of the statement.
            let mut statement = conn.prepare_cached(
                "SELECT r.name, r.outcome FROM scripts AS s CROSS JOIN script_runs AS r \
                 WHERE s.usage <> '' AND r.name = s.name AND r.at_ms >= s.accepted_ms \
                 AND r.outcome LIKE 'exited %'",
            )?;
            let mut rows = statement.query([])?;
            let mut found: HashMap<String, BTreeSet<i32>> = HashMap::new();
            while let Some(row) = rows.next()? {
                if let Some(code) = exit_code(&row.get::<_, String>(1)?) {
                    found.entry(row.get(0)?).or_default().insert(code);
                }
            }
            Ok(found)
        })
    }

    /// The newest vet of each script draft that waits, by draft, as
    /// [`Self::draft_vet`] answers it. A draft with no vet has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(feature = "skills")]
    pub fn waiting_script_vets(&self) -> Result<HashMap<i64, Vet>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {VET_COLUMNS} FROM skill_vets WHERE id IN (\
                   SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = '{SCRIPT}' \
                           AND v.draft = d.id ORDER BY v.id DESC LIMIT 1) \
                   FROM script_drafts AS d WHERE d.status = 'draft')"
            ))?;
            let vets = statement.query_map([], vet_of)?;
            let vets: Vec<Vet> = vets.collect::<rusqlite::Result<_>>()?;
            Ok(vets
                .into_iter()
                .filter_map(|vet| Some((vet.draft?, vet)))
                .collect())
        })
    }

    /// Each kept script that came from a draft, by name, with the newest
    /// vet of that draft, as [`Self::kept_script_draft`] and
    /// [`Self::kept_vet`] answer them. An add of the owner has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(feature = "skills")]
    pub fn drafted_script_vets(&self) -> Result<HashMap<String, Option<Vet>>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {VET_COLUMNS}, s.kept FROM (\
                   SELECT k.name AS kept, (SELECT v.id FROM skill_vets AS v \
                     WHERE v.subject = '{SCRIPT}' AND v.draft = k.draft AND v.name = k.name \
                     ORDER BY v.id DESC LIMIT 1) AS newest \
                   FROM scripts AS k WHERE k.draft <> 0) AS s \
                 LEFT JOIN skill_vets ON id = s.newest"
            ))?;
            let rows = statement.query_map([], |row| {
                let vet = match row.get::<_, Option<i64>>(0)? {
                    Some(_) => Some(vet_of(row)?),
                    None => None,
                };
                Ok((row.get("kept")?, vet))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The vet of each script of `adds`, a list of the name and the digest
    /// of a script that came from no draft, by name. It is the newest vet
    /// of that digest, as [`Self::kept_vet`] answers it. A script with none
    /// has no entry. A name is in the list once.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(feature = "skills")]
    pub fn added_script_vets(
        &self,
        adds: &[(&str, String)],
    ) -> Result<HashMap<String, Vet>, AgentError> {
        if adds.is_empty() {
            return Ok(HashMap::new());
        }
        self.read(|conn| {
            let adds = serde_json::to_string(adds)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {VET_COLUMNS} FROM skill_vets WHERE id IN (\
                   SELECT (SELECT v.id FROM skill_vets AS v WHERE v.subject = '{SCRIPT}' \
                           AND v.name = j.value ->> 0 AND v.digest = j.value ->> 1 \
                           AND (v.draft IS NULL OR EXISTS (SELECT 1 FROM script_drafts AS d \
                             WHERE d.id = v.draft AND d.status = 'accepted')) \
                           ORDER BY v.id DESC LIMIT 1) \
                   FROM json_each(?1) AS j)"
            ))?;
            let vets = statement.query_map(params![adds], vet_of)?;
            let vets: Vec<Vet> = vets.collect::<rusqlite::Result<_>>()?;
            Ok(vets
                .into_iter()
                .map(|vet| (vet.name.clone(), vet))
                .collect())
        })
    }
}

#[cfg(test)]
#[cfg(feature = "skills")]
mod tests;
