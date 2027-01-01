//! The saved scripts of the assistant (ADR 0046).
//!
//! The assistant drafts a script, and the draft waits for the owner. The
//! owner accepts it, and the daemon writes the code to the scripts folder
//! and records its SHA-256 here. `run_script` runs only a script with a
//! row here, and only when the file still has the recorded hash. No tool
//! of the assistant can accept a draft.
//!
//! The run log keeps what ran and with what arguments. A tick changes
//! nothing except through a blessed script, so the log makes that
//! exception visible on the Scripts tab. The log keeps few rows, so the
//! exit codes of each script have a table of their own (issue 341).

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{OptionalExtension, Row, params};

use super::SqliteStores;

/// The most drafts that wait for the owner at once. It bounds the
/// assistant, not the owner, as for skill drafts.
pub const MAX_DRAFTS: i64 = 20;

/// The most rows that the run log keeps. Older rows go, as in the tick log.
pub const MAX_RUNS: i64 = 500;

/// The outcome of a run that goes on. A run that stops with no end, as in
/// a crash, keeps this outcome (issue 120).
pub const STARTED: &str = "started, no end recorded";

/// One script that waits for the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptDraft {
    /// Its number.
    pub id: i64,
    /// The name that `run_script` takes.
    pub name: String,
    /// The sandbox runtime, such as `python3`.
    pub runtime: String,
    /// What it does, and what its arguments and stdin are.
    pub description: String,
    /// The program.
    pub code: String,
    /// When it was drafted, in epoch milliseconds.
    pub created_ms: i64,
    /// Its declared interface as JSON, or empty for a draft from before
    /// ADR `skills-consolidate-before-accept`.
    pub usage: String,
    /// The task that it serves, in one sentence, or empty for a draft from
    /// before ADR `a-skill-is-vetted-for-its-use`. The vet reads it as the
    /// declared use.
    pub purpose: String,
}

/// One script that the owner accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// The name that `run_script` takes.
    pub name: String,
    /// The sandbox runtime, such as `python3`.
    pub runtime: String,
    /// What it does, and what its arguments and stdin are.
    pub description: String,
    /// The file name in the scripts folder.
    pub file: String,
    /// The SHA-256 of the file at acceptance, in lower-case hex.
    pub sha256: String,
    /// When the owner accepted it, in epoch milliseconds.
    pub accepted_ms: i64,
    /// Its declared interface as JSON, or empty when it declares none.
    /// `run_script` checks each call against it.
    pub usage: String,
}

/// One row of the run log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRun {
    /// Its number.
    pub id: i64,
    /// The script.
    pub name: String,
    /// The arguments, as given.
    pub args: Vec<String>,
    /// The stdin, as given.
    pub stdin: Option<String>,
    /// The run of the assistant that called it.
    pub run_id: String,
    /// What happened: `exited 0`, `refused: ...` and so on.
    pub outcome: String,
    /// How long the code ran, in milliseconds.
    pub duration_ms: i64,
    /// When it ran, in epoch milliseconds.
    pub at_ms: i64,
    /// How many times the call started the sandbox. A retry can start it
    /// again (issue 120).
    pub runs: u32,
}

/// A run for the log, before the store numbers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewScriptRun<'a> {
    /// The key of the tool call. A retried call keeps one row.
    pub key: &'a str,
    /// The script.
    pub name: &'a str,
    /// The arguments, as given.
    pub args: &'a [String],
    /// The stdin, as given.
    pub stdin: Option<&'a str>,
    /// The run of the assistant that called it.
    pub run_id: &'a str,
    /// What happened.
    pub outcome: &'a str,
    /// How long the code ran, in milliseconds.
    pub duration_ms: i64,
    /// When it ran, in epoch milliseconds.
    pub at_ms: i64,
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The code of the outcome `exited <code>`, if `outcome` is one.
fn exit_code(outcome: &str) -> Option<i32> {
    outcome.strip_prefix("exited ")?.parse().ok()
}

/// A start count as stored. Code in the sandbox can write `memory.db`, so
/// a value out of range reads as 0 and breaks no read.
fn count(runs: i64) -> u32 {
    u32::try_from(runs).unwrap_or(0)
}

fn draft_of(row: &Row<'_>) -> rusqlite::Result<ScriptDraft> {
    Ok(ScriptDraft {
        id: row.get(0)?,
        name: row.get(1)?,
        runtime: row.get(2)?,
        description: row.get(3)?,
        code: row.get(4)?,
        created_ms: row.get(5)?,
        usage: row.get(6)?,
        purpose: row.get(7)?,
    })
}

fn script_of(row: &Row<'_>) -> rusqlite::Result<Script> {
    Ok(Script {
        name: row.get(0)?,
        runtime: row.get(1)?,
        description: row.get(2)?,
        file: row.get(3)?,
        sha256: row.get(4)?,
        accepted_ms: row.get(5)?,
        usage: row.get(6)?,
    })
}

const DRAFT_COLUMNS: &str = "id, name, runtime, description, code, created_ms, usage, purpose";
const SCRIPT_COLUMNS: &str = "name, runtime, description, file, sha256, accepted_ms, usage";

/// The text of `script` in the mirror: its name, its runtime and what it
/// does. The code stays out: code embeds poorly, and `read_script` shows it.
#[cfg(feature = "aletheia")]
#[must_use]
pub fn script_text(script: &Script) -> String {
    format!(
        "{} ({})\n\n{}",
        script.name, script.runtime, script.description
    )
}

impl SqliteStores {
    /// Stores a draft for the call `key`. Returns its id. A draft with the
    /// name of a waiting draft revises it, so one name waits once. The
    /// caller checks the name and the runtime.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for empty code, or when [`MAX_DRAFTS`] wait.
    /// Returns an error when the store fails.
    pub fn add_script_draft(
        &self,
        key: &str,
        draft: &ScriptDraft,
        now_ms: i64,
    ) -> Result<i64, AgentError> {
        let (name, runtime, description) = (
            draft.name.trim(),
            draft.runtime.trim(),
            draft.description.trim(),
        );
        if draft.code.trim().is_empty() {
            return Err(refuse("the script has no code"));
        }
        let (code, usage, purpose) = (
            draft.code.as_str(),
            draft.usage.as_str(),
            draft.purpose.trim(),
        );
        self.write(|tx| {
            if let Some(id) = tx
                .query_row(
                    "SELECT id FROM script_drafts WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?
            {
                return Ok(Ok(id));
            }
            if let Some(id) = tx
                .query_row(
                    "SELECT id FROM script_drafts WHERE name = ?1 AND status = 'draft'",
                    params![name],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
            {
                tx.execute(
                    "UPDATE script_drafts SET runtime = ?1, description = ?2, code = ?3, \
                     created_ms = ?4, key = ?5, usage = ?7, purpose = ?8, vet_verdict = NULL \
                     WHERE id = ?6",
                    params![runtime, description, code, now_ms, key, id, usage, purpose],
                )?;
                // New code needs a new mark, as for a skill draft: the op
                // that wrote it may have read a page (ADR 0057).
                tx.execute(
                    "DELETE FROM council_marks WHERE kind = 'script' AND item = ?1",
                    params![id],
                )?;
                return Ok(Ok(id));
            }
            let waiting: i64 = tx.query_row(
                "SELECT COUNT(*) FROM script_drafts WHERE status = 'draft'",
                [],
                |row| row.get(0),
            )?;
            if waiting >= MAX_DRAFTS {
                return Ok(Err(refuse(format!(
                    "{MAX_DRAFTS} script drafts wait for the owner. Wait until they decide"
                ))));
            }
            tx.execute(
                "INSERT INTO script_drafts \
                 (name, runtime, description, code, created_ms, key, usage, purpose) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    name,
                    runtime,
                    description,
                    code,
                    now_ms,
                    key,
                    usage,
                    purpose
                ],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?
    }

    /// Records `verdict` as the vet of the waiting draft `draft`, only
    /// while the draft still holds the text that was vetted (ADR
    /// `a-skill-is-vetted-for-its-use`). A revision clears the verdict, so
    /// a vet that ends after a revision records nothing. The council reads
    /// this verdict. Returns whether it changed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn set_script_vet(&self, draft: &ScriptDraft, verdict: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE script_drafts SET vet_verdict = ?1 WHERE id = ?2 AND status = 'draft' \
                 AND name = ?3 AND description = ?4 AND code = ?5 AND purpose = ?6 \
                 AND vet_verdict IS NOT ?1",
                params![
                    verdict,
                    draft.id,
                    draft.name,
                    draft.description,
                    draft.code,
                    draft.purpose
                ],
            )? == 1)
        })
    }

    /// The drafts that wait, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn script_drafts(&self) -> Result<Vec<ScriptDraft>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {DRAFT_COLUMNS} FROM script_drafts WHERE status = 'draft' ORDER BY id"
            ))?;
            let rows = statement.query_map([], draft_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The draft `id`, if it waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn script_draft(&self, id: i64) -> Result<Option<ScriptDraft>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {DRAFT_COLUMNS} FROM script_drafts \
                         WHERE id = ?1 AND status = 'draft'"
                    ),
                    params![id],
                    draft_of,
                )
                .optional()?)
        })
    }

    /// Declines the waiting draft `id`. Returns whether it waited.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn decline_script_draft(&self, id: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE script_drafts SET status = 'declined' WHERE id = ?1 AND status = 'draft'",
                params![id],
            )? == 1)
        })
    }

    /// Accepts the waiting draft `id` as `script`, in one transaction: the
    /// draft closes, and the script replaces any script of its name.
    /// Returns whether the draft waited. The daemon writes the file first,
    /// so a row never names a file that was not written.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accept_script_draft(&self, id: i64, script: &Script) -> Result<bool, AgentError> {
        self.write(|tx| {
            let closed = tx.execute(
                "UPDATE script_drafts SET status = 'accepted' WHERE id = ?1 AND status = 'draft'",
                params![id],
            )? == 1;
            if closed {
                #[cfg(feature = "aletheia")]
                let capture = self.capture_scope(crate::aletheia::Mirrored::Script);
                #[cfg(feature = "aletheia")]
                let changed = capture.is_some() && !tx.query_row("SELECT EXISTS(SELECT 1 FROM scripts WHERE name=?1 AND runtime=?2 AND description=?3)", params![script.name,script.runtime,script.description], |row| row.get::<_,bool>(0))?;
                tx.execute(
                    "INSERT INTO scripts (name, runtime, description, file, sha256, accepted_ms, \
                     draft, usage) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                     ON CONFLICT (name) DO UPDATE SET \
                     runtime = excluded.runtime, description = excluded.description, \
                     file = excluded.file, sha256 = excluded.sha256, \
                     accepted_ms = excluded.accepted_ms, draft = excluded.draft, \
                     usage = excluded.usage",
                    params![
                        script.name,
                        script.runtime,
                        script.description,
                        script.file,
                        script.sha256,
                        script.accepted_ms,
                        id,
                        script.usage
                    ],
                )?;
                #[cfg(feature = "aletheia")]
                if let Some(scope) = capture.filter(|_| changed) {
                    crate::aletheia::Mirrored::Script.enqueue(
                        tx, &scope,
                        &script.name,
                        Some(&script_text(script)),
                        script.accepted_ms,
                    )?;
                }
            }
            Ok(closed)
        })
    }

    /// Keeps `script` as an accepted script that came from no draft (ADR
    /// `the-owner-adds-a-script`). It writes over a script of the name. Its
    /// `draft` is 0, as no draft has that id.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn put_owner_script(&self, script: &Script) -> Result<(), AgentError> {
        self.write(|tx| {
            #[cfg(feature = "aletheia")]
            let capture = self.capture_scope(crate::aletheia::Mirrored::Script);
            #[cfg(feature = "aletheia")]
            let changed = capture.is_some() && !tx.query_row("SELECT EXISTS(SELECT 1 FROM scripts WHERE name=?1 AND runtime=?2 AND description=?3)", params![script.name,script.runtime,script.description], |row| row.get::<_,bool>(0))?;
            tx.execute(
                "INSERT INTO scripts (name, runtime, description, file, sha256, accepted_ms, \
                 draft, usage) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7) \
                 ON CONFLICT (name) DO UPDATE SET \
                 runtime = excluded.runtime, description = excluded.description, \
                 file = excluded.file, sha256 = excluded.sha256, \
                 accepted_ms = excluded.accepted_ms, draft = 0, usage = excluded.usage",
                params![
                    script.name,
                    script.runtime,
                    script.description,
                    script.file,
                    script.sha256,
                    script.accepted_ms,
                    script.usage
                ],
            )?;
            #[cfg(feature = "aletheia")]
            if let Some(scope) = capture.filter(|_| changed) {
                crate::aletheia::Mirrored::Script.enqueue(
                    tx, &scope,
                    &script.name,
                    Some(&script_text(script)),
                    script.accepted_ms,
                )?;
            }
            Ok(())
        })
    }

    /// The accepted scripts, by name.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn scripts(&self) -> Result<Vec<Script>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {SCRIPT_COLUMNS} FROM scripts ORDER BY name"
            ))?;
            let rows = statement.query_map([], script_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The accepted draft that the kept script `name` came from, or `None`
    /// for an add of the owner or zerg or no script.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_script_draft(&self, name: &str) -> Result<Option<i64>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT NULLIF(draft, 0) FROM scripts WHERE name = ?1",
                    params![name],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten())
        })
    }

    /// The purpose of the accepted draft that the kept script `name` came
    /// from, or `None` for an add or no script.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_script_purpose(&self, name: &str) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT d.purpose FROM scripts s JOIN script_drafts d ON d.id = s.draft \
                     WHERE s.name = ?1",
                    params![name],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })
    }

    /// The accepted script `name`, if any.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn script(&self, name: &str) -> Result<Option<Script>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {SCRIPT_COLUMNS} FROM scripts WHERE name = ?1"),
                    params![name],
                    script_of,
                )
                .optional()?)
        })
    }

    /// The exit codes that runs of the script `name` returned at or after
    /// `since_ms`, the time of its accept, in order. The trim of the run
    /// log drops none of them (issue 341).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn script_exit_codes(&self, name: &str, since_ms: i64) -> Result<Vec<i32>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT code FROM script_exits WHERE name = ?1 AND at_ms >= ?2 ORDER BY code",
            )?;
            let codes = statement.query_map(params![name, since_ms], |row| row.get(0))?;
            Ok(codes.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Removes the accepted script `name`, so `run_script` refuses it, and
    /// its exit codes. Returns whether it was there.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn retire_script(&self, name: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM script_exits WHERE name = ?1", params![name])?;
            let retired = tx.execute("DELETE FROM scripts WHERE name = ?1", params![name])? == 1;
            #[cfg(feature = "aletheia")]
            if let Some(scope) = self
                .capture_scope(crate::aletheia::Mirrored::Script)
                .filter(|_| retired)
            {
                crate::aletheia::Mirrored::Script.enqueue(
                    tx,
                    &scope,
                    name,
                    None,
                    crate::aletheia::now_ms(),
                )?;
            }
            Ok(retired)
        })
    }

    /// Logs the start of a run before the code runs, and returns the start
    /// count of the call. Each start adds 1 to the count on the row of its
    /// key (issue 120). Keeps the newest [`MAX_RUNS`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails or the arguments do not
    /// encode.
    pub fn start_script_run(&self, run: &NewScriptRun<'_>) -> Result<u32, AgentError> {
        self.log_script_run(run, 1)
    }

    /// Logs how an attempt of a call ended: a refusal, or the end of a run
    /// that [`Self::start_script_run`] started. A retried call keeps one
    /// row, and the row shows the newest attempt. Keeps the newest
    /// [`MAX_RUNS`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails or the arguments do not
    /// encode.
    pub fn record_script_run(&self, run: &NewScriptRun<'_>) -> Result<(), AgentError> {
        self.log_script_run(run, 0).map(drop)
    }

    /// Writes `run` on the row of its key, adds `started` to its start
    /// count, and returns the count. An exit code goes to `script_exits`
    /// too, with the start of the newest run that returned it.
    fn log_script_run(&self, run: &NewScriptRun<'_>, started: u32) -> Result<u32, AgentError> {
        let args = serde_json::to_string(run.args).map_err(|error| {
            AgentError::new(
                ErrorKind::Decode,
                format!("the arguments do not encode: {error}"),
            )
        })?;
        self.write(|tx| {
            let runs = tx.query_row(
                "INSERT INTO script_runs (name, args, stdin, run_id, outcome, duration_ms, at_ms, \
                 key, runs) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT (key) DO UPDATE SET outcome = excluded.outcome, \
                 duration_ms = excluded.duration_ms, at_ms = excluded.at_ms, \
                 runs = runs + excluded.runs \
                 RETURNING runs",
                params![
                    run.name,
                    args,
                    run.stdin,
                    run.run_id,
                    run.outcome,
                    run.duration_ms,
                    run.at_ms,
                    run.key,
                    started
                ],
                |row| row.get::<_, i64>(0),
            )?;
            if let Some(code) = exit_code(run.outcome) {
                tx.execute(
                    "INSERT INTO script_exits (name, code, at_ms) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (name, code) DO UPDATE SET at_ms = MAX(at_ms, excluded.at_ms)",
                    params![run.name, code, run.at_ms],
                )?;
            }
            // An update takes an id too, so the trim counts rows, not ids.
            tx.execute(
                "DELETE FROM script_runs WHERE id <= (SELECT id FROM script_runs \
                 ORDER BY id DESC LIMIT 1 OFFSET ?1) \
                 /* scan: the newest keep + 1 rows, in id order */",
                params![MAX_RUNS],
            )?;
            Ok(count(runs))
        })
    }

    /// The newest `limit` runs, the newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails or a row does not decode.
    pub fn script_runs(&self, limit: u32) -> Result<Vec<ScriptRun>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, name, args, stdin, run_id, outcome, duration_ms, at_ms, runs \
                 FROM script_runs ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            })?;
            let mut runs = Vec::new();
            for row in rows {
                let (id, name, args, stdin, run_id, outcome, duration_ms, at_ms, count) = row?;
                runs.push(ScriptRun {
                    id,
                    name,
                    args: super::decode(&args)?,
                    stdin,
                    run_id,
                    outcome,
                    duration_ms,
                    at_ms,
                    runs: self::count(count),
                });
            }
            Ok(runs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str, code: &str) -> ScriptDraft {
        ScriptDraft {
            id: 0,
            name: name.to_owned(),
            runtime: String::from("python3"),
            description: String::from("Walk a repository."),
            code: code.to_owned(),
            created_ms: 0,
            usage: String::new(),
            purpose: String::new(),
        }
    }

    fn script(name: &str, sha: &str) -> Script {
        Script {
            name: name.to_owned(),
            runtime: String::from("python3"),
            description: String::from("Walk a repository."),
            file: format!("{name}.py"),
            sha256: sha.to_owned(),
            accepted_ms: 5,
            usage: String::new(),
        }
    }

    #[test]
    fn a_draft_waits_once_and_a_retry_or_a_revision_keeps_its_id() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_script_draft("k1", &draft("walk", "print(1)"), 1)
            .unwrap();
        assert_eq!(
            stores
                .add_script_draft("k1", &draft("walk", "print(9)"), 2)
                .unwrap(),
            id,
            "a retried call drafts once"
        );
        assert_eq!(stores.script_draft(id).unwrap().unwrap().code, "print(1)");
        let revised = stores
            .add_script_draft("k2", &draft("walk", "print(2)"), 3)
            .unwrap();
        assert_eq!(revised, id, "the waiting draft is revised in place");
        let drafts = stores.script_drafts().unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].code, "print(2)");
        assert_eq!(drafts[0].created_ms, 3);
    }

    #[test]
    fn empty_code_or_a_full_list_is_refused() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let error = stores
            .add_script_draft("e", &draft("walk", "  \n"), 0)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool);
        for n in 0..MAX_DRAFTS {
            stores
                .add_script_draft(&format!("d{n}"), &draft(&format!("s{n}"), "x"), 0)
                .unwrap();
        }
        let error = stores
            .add_script_draft("over", &draft("more", "x"), 0)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool);
        // A revision of a waiting draft still fits.
        stores
            .add_script_draft("again", &draft("s0", "y"), 0)
            .unwrap();
    }

    #[test]
    fn acceptance_closes_the_draft_and_pins_the_script_once() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_script_draft("k", &draft("walk", "print(1)"), 1)
            .unwrap();
        assert!(
            stores
                .accept_script_draft(id, &script("walk", "aa"))
                .unwrap()
        );
        assert!(
            !stores
                .accept_script_draft(id, &script("walk", "bb"))
                .unwrap(),
            "a closed draft accepts once"
        );
        assert_eq!(stores.script_drafts().unwrap(), []);
        assert_eq!(stores.script("walk").unwrap().unwrap().sha256, "aa");
        // A revision of an accepted script replaces its row.
        let next = stores
            .add_script_draft("k2", &draft("walk", "print(2)"), 2)
            .unwrap();
        assert_ne!(next, id);
        assert!(
            stores
                .accept_script_draft(next, &script("walk", "cc"))
                .unwrap()
        );
        assert_eq!(stores.scripts().unwrap(), [script("walk", "cc")]);
        assert!(stores.retire_script("walk").unwrap());
        assert!(!stores.retire_script("walk").unwrap());
        assert_eq!(stores.script("walk").unwrap(), None);
    }

    #[test]
    fn a_declined_draft_leaves_the_queue_and_accepts_nothing() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_script_draft("k", &draft("walk", "print(1)"), 1)
            .unwrap();
        assert!(stores.decline_script_draft(id).unwrap());
        assert!(!stores.decline_script_draft(id).unwrap());
        assert!(
            !stores
                .accept_script_draft(id, &script("walk", "aa"))
                .unwrap()
        );
        assert_eq!(stores.scripts().unwrap(), []);
    }

    #[test]
    fn the_run_log_keeps_each_call_once_and_the_newest_first() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let args = vec![String::from("a b"), String::from("$(x)")];
        let run = |key: &'static str, at_ms: i64| NewScriptRun {
            key,
            name: "walk",
            args: &args,
            stdin: Some("in"),
            run_id: "run-1",
            outcome: "exited 0",
            duration_ms: 7,
            at_ms,
        };
        stores.record_script_run(&run("k1", 1)).unwrap();
        stores.record_script_run(&run("k1", 1)).unwrap();
        stores.record_script_run(&run("k2", 2)).unwrap();
        let runs = stores.script_runs(10).unwrap();
        assert_eq!(runs.len(), 2, "a retried call keeps one row");
        assert_eq!(runs[0].at_ms, 2);
        assert_eq!(runs[1].args, args);
        assert_eq!(runs[1].stdin.as_deref(), Some("in"));
    }

    #[test]
    fn the_run_log_keeps_its_size() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in 0..=MAX_RUNS {
            stores
                .record_script_run(&NewScriptRun {
                    key: &format!("k{n}"),
                    name: "walk",
                    args: &[],
                    stdin: None,
                    run_id: "r",
                    outcome: "exited 0",
                    duration_ms: 0,
                    at_ms: n,
                })
                .unwrap();
        }
        let runs = stores.script_runs(u32::MAX).unwrap();
        assert_eq!(i64::try_from(runs.len()).unwrap(), MAX_RUNS);
        assert_eq!(runs[0].at_ms, MAX_RUNS);
    }

    fn attempt<'a>(key: &'a str, outcome: &'a str, at_ms: i64) -> NewScriptRun<'a> {
        NewScriptRun {
            key,
            name: "count",
            args: &[],
            stdin: None,
            run_id: "run-1",
            outcome,
            duration_ms: 0,
            at_ms,
        }
    }

    /// Issue 120: a run writes its row twice, and each write takes an id.
    /// The log still keeps [`MAX_RUNS`] rows.
    #[test]
    fn the_run_log_keeps_its_size_when_each_run_starts_and_ends() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in 0..=MAX_RUNS {
            let key = format!("k{n}");
            stores.start_script_run(&attempt(&key, STARTED, n)).unwrap();
            stores
                .record_script_run(&attempt(&key, "exited 0", n))
                .unwrap();
        }
        let runs = stores.script_runs(u32::MAX).unwrap();
        assert_eq!(i64::try_from(runs.len()).unwrap(), MAX_RUNS);
        assert_eq!(runs[0].at_ms, MAX_RUNS);
    }

    /// Issue 120: a retry that runs the code again counts on the row of
    /// its call. The row shows the newest attempt.
    #[test]
    fn a_retry_that_runs_again_counts_each_run() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(
            stores.start_script_run(&attempt("k1", STARTED, 1)).unwrap(),
            1
        );
        stores
            .record_script_run(&attempt("k1", "exited 0", 1))
            .unwrap();
        assert_eq!(
            stores.start_script_run(&attempt("k1", STARTED, 2)).unwrap(),
            2
        );
        stores
            .record_script_run(&attempt("k1", "exited 1", 2))
            .unwrap();
        let runs = stores.script_runs(10).unwrap();
        assert_eq!(runs.len(), 1, "a call keeps one row");
        assert_eq!(runs[0].runs, 2);
        assert_eq!(runs[0].outcome, "exited 1");
        assert_eq!(runs[0].at_ms, 2);
    }

    /// Issue 120: a run with no end keeps its start in the log. A crash
    /// before the end does not hide that the code ran.
    #[test]
    fn a_run_with_no_end_shows_that_it_started() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.start_script_run(&attempt("k1", STARTED, 1)).unwrap();
        let runs = stores.script_runs(10).unwrap();
        assert_eq!(runs[0].outcome, STARTED);
        assert_eq!(runs[0].runs, 1);
    }

    /// Issue 120: a refusal runs no code. It counts no run, and it keeps
    /// the count of the runs before it.
    #[test]
    fn a_refusal_counts_no_run() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_script_run(&attempt("k1", "refused: changed", 1))
            .unwrap();
        stores.start_script_run(&attempt("k2", STARTED, 2)).unwrap();
        stores
            .record_script_run(&attempt("k2", "refused: changed", 3))
            .unwrap();
        let runs = stores.script_runs(10).unwrap();
        assert_eq!(
            (runs[1].runs, runs[1].outcome.as_str()),
            (0, "refused: changed")
        );
        assert_eq!(
            (runs[0].runs, runs[0].outcome.as_str()),
            (1, "refused: changed")
        );
    }

    /// Issue 120: an upgrade from schema 28 adds the count. An old row
    /// that ran has 1, and an old refusal has 0. So a retry of an old call
    /// counts 2.
    #[test]
    fn an_old_row_that_ran_counts_one_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE script_runs (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, \
             args TEXT NOT NULL, stdin TEXT, run_id TEXT NOT NULL, outcome TEXT NOT NULL, \
             duration_ms INTEGER NOT NULL, at_ms INTEGER NOT NULL, key TEXT UNIQUE); \
             INSERT INTO script_runs (name, args, run_id, outcome, duration_ms, at_ms, key) \
             VALUES ('old', '[]', 'r', 'exited 0', 0, 0, 'k'), \
             ('old', '[]', 'r', 'refused: changed', 0, 1, 'n'); \
             PRAGMA user_version = 28;",
        )
        .unwrap();
        drop(conn);
        let stores = SqliteStores::open(&path).unwrap();
        let runs = stores.script_runs(10).unwrap();
        assert_eq!((runs[0].runs, runs[1].runs), (0, 1));
        assert_eq!(
            stores.start_script_run(&attempt("k", STARTED, 1)).unwrap(),
            2
        );
    }

    /// Issue 341: the exit codes of a script outlive the rows of the run
    /// log. The runs of another script and the refused calls trim that log
    /// too.
    #[test]
    fn an_exit_code_outlives_the_run_log() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_script_run(&attempt("odd", "exited 3", 1))
            .unwrap();
        for n in 0..=MAX_RUNS {
            stores
                .record_script_run(&NewScriptRun {
                    name: "other",
                    ..attempt(&format!("k{n}"), "refused: changed", n)
                })
                .unwrap();
        }
        let runs = stores.script_runs(u32::MAX).unwrap();
        assert!(runs.iter().all(|run| run.name == "other"));
        assert_eq!(stores.script_exit_codes("count", 1).unwrap(), [3]);
        assert_eq!(
            stores.script_exit_codes("other", 0).unwrap(),
            [] as [i32; 0]
        );
    }

    /// The codes since an accept are the codes of the runs that started at
    /// or after it. A late end of an older run does not move a code back.
    #[test]
    fn an_exit_code_counts_from_the_newest_run_that_returned_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for (key, outcome, at_ms) in [
            ("k1", "exited 3", 10),
            ("k2", "exited 1", 30),
            ("k3", "exited 1", 20),
            ("k4", "exited -1", 30),
            ("k5", "signal 9", 30),
            ("k6", "timed out", 30),
        ] {
            stores
                .record_script_run(&attempt(key, outcome, at_ms))
                .unwrap();
        }
        assert_eq!(stores.script_exit_codes("count", 0).unwrap(), [-1, 1, 3]);
        assert_eq!(stores.script_exit_codes("count", 10).unwrap(), [-1, 1, 3]);
        assert_eq!(stores.script_exit_codes("count", 11).unwrap(), [-1, 1]);
        assert_eq!(stores.script_exit_codes("count", 30).unwrap(), [-1, 1]);
        assert_eq!(
            stores.script_exit_codes("count", 31).unwrap(),
            [] as [i32; 0]
        );
    }

    /// A retry writes over the outcome on the row of its call. The code of
    /// the first attempt stays known.
    #[test]
    fn a_retry_keeps_the_exit_code_of_the_first_attempt() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_script_run(&attempt("k1", "exited 3", 1))
            .unwrap();
        stores
            .record_script_run(&attempt("k1", "exited 0", 2))
            .unwrap();
        assert_eq!(stores.script_exit_codes("count", 0).unwrap(), [0, 3]);
    }

    /// A retire forgets the codes of its script, and of no other script.
    #[test]
    fn a_retire_forgets_the_exit_codes() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for name in ["walk", "count"] {
            stores.put_owner_script(&script(name, "aa")).unwrap();
            stores
                .record_script_run(&NewScriptRun {
                    name,
                    ..attempt(name, "exited 3", 9)
                })
                .unwrap();
        }
        assert!(stores.retire_script("walk").unwrap());
        assert_eq!(stores.script_exit_codes("walk", 0).unwrap(), [] as [i32; 0]);
        assert_eq!(stores.script_exit_codes("count", 0).unwrap(), [3]);
    }

    /// Issue 341: an upgrade from schema 37 keeps the codes that the run
    /// log still holds, each with its newest run.
    #[test]
    fn an_upgrade_keeps_the_exit_codes_of_the_run_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        for (key, outcome, at_ms) in [
            ("k1", "exited 3", 10),
            ("k2", "exited 3", 20),
            ("k3", "exited -1", 5),
            ("k4", "refused: changed", 30),
        ] {
            stores
                .record_script_run(&attempt(key, outcome, at_ms))
                .unwrap();
        }
        drop(stores);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE script_exits; PRAGMA user_version = 37;")
            .unwrap();
        drop(conn);
        for _ in 0..2 {
            let stores = SqliteStores::open(&path).unwrap();
            assert_eq!(stores.script_exit_codes("count", 0).unwrap(), [-1, 3]);
            assert_eq!(stores.script_exit_codes("count", 20).unwrap(), [3]);
            assert_eq!(
                stores.script_exit_codes("count", 21).unwrap(),
                [] as [i32; 0]
            );
        }
    }

    /// The vet verdict holds only for the text that was vetted. A
    /// revision clears it, and a vet of the old text records nothing (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[test]
    fn a_revision_clears_the_vet_and_a_late_vet_records_nothing() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_script_draft("k1", &draft("walk", "echo 1"), 1)
            .unwrap();
        let vetted = ScriptDraft {
            id,
            ..draft("walk", "echo 1")
        };
        let kinds = crate::waiting::CouncilKinds {
            scripts: true,
            vetted_scripts: true,
            ..crate::waiting::CouncilKinds::default()
        };
        assert!(stores.set_script_vet(&vetted, "flag").unwrap());
        assert!(
            !stores.set_script_vet(&vetted, "flag").unwrap(),
            "no change"
        );
        assert_eq!(
            stores.waiting(kinds).unwrap().scripts,
            1,
            "a flag waits for the owner"
        );
        stores
            .add_script_draft("k2", &draft("walk", "echo 2"), 2)
            .unwrap();
        assert_eq!(
            stores.waiting(kinds).unwrap().scripts,
            0,
            "the revision waits for its vet"
        );
        assert!(
            !stores.set_script_vet(&vetted, "clear").unwrap(),
            "a vet of the old text records nothing"
        );
    }

    /// The vet of a kept script is the vet of its installed text. A
    /// revision that waits or that the owner declined never hides it, and
    /// a newer vet of an add never hides a draft accepted over the add.
    #[cfg(feature = "skills")]
    #[test]
    fn a_kept_script_keeps_the_vet_of_its_installed_text() {
        use crate::skill_vets::{KeptText, NewVet, SCRIPT};
        let stores = SqliteStores::open_in_memory().unwrap();
        let vet = |draft: Option<i64>, digest: &'static str, verdict: &'static str| NewVet {
            subject: SCRIPT,
            name: "walk",
            draft,
            digest,
            verdict,
            ops: "[]",
            note: None,
            prompt: "vet-1",
            model: "m",
            usage: None,
            at_ms: 1,
        };
        let kept = |stores: &SqliteStores, digest: &str| {
            let draft = stores.kept_script_draft("walk").unwrap();
            stores
                .kept_vet(SCRIPT, "walk", &KeptText { digest, draft })
                .unwrap()
                .map(|vet| vet.verdict)
        };
        let script = |accepted_ms: i64| Script {
            name: String::from("walk"),
            runtime: String::from("sh"),
            description: String::from("d"),
            file: String::from("walk.sh"),
            sha256: String::from("ab"),
            accepted_ms,
            usage: String::new(),
        };
        let first = stores
            .add_script_draft("k1", &draft("walk", "echo 1"), 1)
            .unwrap();
        stores.add_vet(&vet(Some(first), "d1", "flag")).unwrap();
        assert_eq!(kept(&stores, "d1"), None, "a waiting draft is not kept");
        assert!(stores.accept_script_draft(first, &script(2)).unwrap());
        assert_eq!(kept(&stores, "d1").as_deref(), Some("flag"));
        let revision = stores
            .add_script_draft("k2", &draft("walk", "echo 2"), 3)
            .unwrap();
        stores.add_vet(&vet(Some(revision), "d2", "clear")).unwrap();
        assert_eq!(
            kept(&stores, "d1").as_deref(),
            Some("flag"),
            "a waiting revision hides nothing"
        );
        assert!(stores.decline_script_draft(revision).unwrap());
        assert_eq!(
            kept(&stores, "d1").as_deref(),
            Some("flag"),
            "a declined revision hides nothing"
        );

        // A flagged draft waits while the owner adds a clear text.
        let flagged = stores
            .add_script_draft("k3", &draft("walk", "echo 3"), 4)
            .unwrap();
        stores.add_vet(&vet(Some(flagged), "d3", "flag")).unwrap();
        stores.put_owner_script(&script(5)).unwrap();
        assert_eq!(kept(&stores, "add"), None, "the add waits for its vet");
        stores.add_vet(&vet(None, "add", "clear")).unwrap();
        assert_eq!(kept(&stores, "add").as_deref(), Some("clear"));

        // The owner then accepts the flagged draft over the add.
        assert!(stores.accept_script_draft(flagged, &script(6)).unwrap());
        assert_eq!(
            kept(&stores, "d3").as_deref(),
            Some("flag"),
            "the installed draft shows its own vet, not the newer add"
        );
    }
}
