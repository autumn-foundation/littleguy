//! Goals and ideas: what the assistant does, and what it plans.
//!
//! - An **idea** is a thing to plan and research. The assistant files one
//!   and adds research notes to it.
//! - A **goal** is a thing to do. The assistant proposes one, often from an
//!   idea. It does nothing until the owner accepts it, as a refine overlay
//!   does nothing until the owner activates it. An active goal can ask for
//!   a check every so often, and it keeps progress notes.
//!
//! So every change that the assistant makes is safe on a run with no person
//! present: it files, notes, proposes, finishes and concludes. Only the
//! owner accepts, declines, drops and reopens.
//!
//! An idea is `open`, `answered`, `promoted` or `dropped`. The assistant
//! concludes an open idea that its research answered, and the idea leaves
//! the open list (ADR 0041). Its row and its notes stay. The owner reopens
//! it when they disagree. An accepted goal promotes its idea, and the owner
//! drops an idea that is open or answered.
//!
//! An idea stays open while a goal from it waits (ADR
//! `a-waiting-goal-keeps-its-idea-open`). The assistant cannot conclude
//! it, and a drop declines the goal.
//!
//! Each insert of a tool call carries the key of that call. A retried call
//! therefore adds one row, and gets back the same id. The key also names
//! the write that an undo takes back (ADR `a-plan-write-takes-back-itself`).

use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::plan_undo::{Filed, ended_by, take_note, withdraw};
use littleguy_core::wake_undo::Step;
use rusqlite::{OptionalExtension, Transaction, params};

use super::{Failure, SqliteStores};

/// The most ideas that stay open at once. A run that files ideas in a loop
/// stops here.
pub const MAX_OPEN_IDEAS: i64 = 100;

/// The most goals that wait for the owner at once.
pub const MAX_PROPOSED_GOALS: i64 = 20;

/// The most goals that stay active at once.
pub const MAX_ACTIVE_GOALS: i64 = 50;

/// The notes of each item in a listing, newest last.
pub const LISTED_NOTES: i64 = 5;

/// The answered ideas in the owner's listing, the last concluded first.
pub const LISTED_ANSWERED: i64 = 20;

/// The longest time between two checks of a goal, in seconds: one year.
/// A longer interval is refused (issue #140).
pub const MAX_CHECK_EVERY_SECS: i64 = 365 * 24 * 60 * 60;

/// The longest time between two checks, for messages.
pub const MAX_CHECK_EVERY: &str = "one year";

/// When the next check of a goal is due: `every_secs` after `now_ms`, in
/// epoch milliseconds.
///
/// The sum runs in `i128` and stays in the bounds of an `i64`. So it never
/// overflows, and SQLite never stores it as a REAL (issue #140). Verus
/// proves it in `formal/verus/src/goal_check.rs`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the sum is in the bounds of an i64 before the cast"
)]
pub const fn next_check_ms(now_ms: i64, every_secs: i64) -> i64 {
    // mirror-begin next_check_ms
    let due = now_ms as i128 + every_secs as i128 * 1_000;
    if due > i64::MAX as i128 {
        i64::MAX
    } else if due < i64::MIN as i128 {
        i64::MIN
    } else {
        due as i64
    }
    // mirror-end next_check_ms
}

/// Where a goal stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    /// The assistant proposed it. It waits for the owner.
    Proposed,
    /// The owner accepted it. The assistant works on it.
    Active,
    /// The assistant finished it.
    Done,
    /// The owner declined the proposal.
    Declined,
    /// The owner dropped the active goal.
    Dropped,
}

impl GoalStatus {
    /// The name in the store and on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Active => "active",
            Self::Done => "done",
            Self::Declined => "declined",
            Self::Dropped => "dropped",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [
            Self::Proposed,
            Self::Active,
            Self::Done,
            Self::Declined,
            Self::Dropped,
        ]
        .into_iter()
        .find(|status| status.as_str() == text)
    }
}

/// One note of a goal or an idea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// When it was written, in epoch milliseconds.
    pub at_ms: i64,
    /// The text.
    pub text: String,
}

/// One idea that is open or answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idea {
    /// The number that the owner and the assistant use.
    pub id: i64,
    /// A short name.
    pub title: String,
    /// What the idea is.
    pub body: String,
    /// When it was filed, in epoch milliseconds.
    pub created_ms: i64,
    /// The newest research notes, oldest first.
    pub notes: Vec<Note>,
}

/// One goal that waits for the owner or is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    /// The number that the owner and the assistant use.
    pub id: i64,
    /// Proposed or active.
    pub status: GoalStatus,
    /// A short name.
    pub title: String,
    /// Why it matters.
    pub why: String,
    /// The time between two checks, in seconds, at most
    /// [`MAX_CHECK_EVERY_SECS`]. `None`: no checks.
    pub check_every_secs: Option<i64>,
    /// When the next check is due, in epoch milliseconds. Only an active
    /// goal has one.
    pub next_check_ms: Option<i64>,
    /// The idea that it came from.
    pub idea: Option<i64>,
    /// When it was proposed, in epoch milliseconds.
    pub created_ms: i64,
    /// The newest progress notes, oldest first.
    pub notes: Vec<Note>,
}

/// The goals that wait or are active, the open ideas and the answered
/// ones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plans {
    /// The active goals, the first due first, then the proposed ones.
    pub goals: Vec<Goal>,
    /// The open ideas, the oldest first.
    pub ideas: Vec<Idea>,
    /// The newest [`LISTED_ANSWERED`] answered ideas, the last concluded
    /// first. Only the owner's listing shows them: the assistant's working
    /// set is the open ideas.
    pub answered: Vec<Idea>,
}

/// The goals that wait or are active and the open ideas: the working set
/// of the assistant, without the answered ideas of the owner's listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Current {
    /// The active goals, the first due first, then the proposed ones.
    pub goals: Vec<Goal>,
    /// The open ideas, the oldest first.
    pub ideas: Vec<Idea>,
}

/// A refusal that the model can read and act on.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// `text` trimmed, refused when it is empty.
fn checked<'a>(what: &str, text: &'a str) -> Result<&'a str, AgentError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(refuse(format!("the {what} is empty")));
    }
    Ok(text)
}

/// The id of the row of `table` that the call `key` added, if any.
fn keyed(tx: &Transaction<'_>, table: &str, key: &str) -> Result<Option<i64>, Failure> {
    Ok(tx
        .query_row(
            &format!("SELECT id FROM {table} WHERE key = ?1"),
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

/// The status of the row `id` of `table`, if the row exists.
fn status(tx: &Transaction<'_>, table: &str, id: i64) -> Result<Option<String>, Failure> {
    Ok(tx
        .query_row(
            &format!("SELECT status FROM {table} WHERE id = ?1"),
            params![id],
            |row| row.get(0),
        )
        .optional()?)
}

/// The status of the row `id` of `table` that the call `key` added, if
/// the row exists.
fn status_of_call(
    tx: &Transaction<'_>,
    table: &str,
    id: i64,
    key: &str,
) -> Result<Option<String>, Failure> {
    if keyed(tx, table, key)? == Some(id) {
        status(tx, table, id)
    } else {
        Ok(None)
    }
}

/// The note that the call `key` wrote on the item `owner`, and the newest
/// note of that item, both in `table`.
fn note_of_call(
    tx: &Transaction<'_>,
    table: &str,
    owner: i64,
    key: &str,
) -> Result<Option<(i64, i64)>, Failure> {
    let column = owner_column(table);
    Ok(tx
        .query_row(
            &format!(
                "SELECT id, (SELECT MAX(id) FROM {table} WHERE {column} = ?1) \
                 FROM {table} WHERE key = ?2 AND {column} = ?1"
            ),
            params![owner, key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// The column of `table` that names the item of a note.
fn owner_column(table: &str) -> &'static str {
    if table == "goal_notes" {
        "goal"
    } else {
        "idea"
    }
}

/// The rows of `table` with `status`.
fn count(tx: &Transaction<'_>, table: &str, status: &str) -> Result<i64, Failure> {
    Ok(tx.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE status = ?1"),
        params![status],
        |row| row.get(0),
    )?)
}

/// Adds a note to `owner` in `table`, once for `key`. Every note stays.
fn add_note(
    tx: &Transaction<'_>,
    table: &str,
    owner: i64,
    key: &str,
    text: &str,
    now_ms: i64,
) -> Result<(), Failure> {
    let column = owner_column(table);
    tx.execute(
        &format!(
            "INSERT INTO {table} ({column}, text, at_ms, key) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (key) DO NOTHING"
        ),
        params![owner, text, now_ms, key],
    )?;
    Ok(())
}

/// Moves goal `id` from `from` to `to`. Returns whether it was at `from`.
fn move_goal(
    tx: &Transaction<'_>,
    id: i64,
    from: GoalStatus,
    to: GoalStatus,
) -> Result<bool, Failure> {
    Ok(tx.execute(
        "UPDATE goals SET status = ?3, next_check_ms = NULL WHERE id = ?1 AND status = ?2",
        params![id, from.as_str(), to.as_str()],
    )? == 1)
}

/// Sets the next check of goal `id` one interval after `now_ms`. A goal
/// with no interval keeps no check. Rust computes the time, so SQL does
/// not overflow it into a REAL (issue #140).
fn plan_check(tx: &Transaction<'_>, id: i64, now_ms: i64) -> Result<(), Failure> {
    let every: Option<i64> = tx
        .query_row(
            "SELECT check_every_secs FROM goals WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if let Some(every) = every {
        tx.execute(
            "UPDATE goals SET next_check_ms = ?2 WHERE id = ?1",
            params![id, next_check_ms(now_ms, every)],
        )?;
    }
    Ok(())
}

/// Repairs the goals that an older build stored (issue #140), at each
/// open. A goal is broken when its interval is over
/// [`MAX_CHECK_EVERY_SECS`] or is not an integer, or when SQL overflowed
/// its next check into a REAL. For each broken goal:
///
/// - The interval is held between one minute and the bound.
/// - An active goal with an interval is due one interval after `now_ms`.
///   Any other goal has no check.
///
/// One read finds the broken goals. A store with none takes no write, so
/// an open does not wait for a lock.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(crate) fn repair_goals(conn: &rusqlite::Connection, now_ms: i64) -> rusqlite::Result<()> {
    let broken: Vec<(i64, String, Option<i64>)> = conn
        .prepare(
            "SELECT id, status, CAST(check_every_secs AS INTEGER) FROM goals \
             WHERE typeof(check_every_secs) NOT IN ('integer', 'null') \
             OR check_every_secs > ?1 \
             OR typeof(next_check_ms) NOT IN ('integer', 'null')",
        )?
        .query_map(params![MAX_CHECK_EVERY_SECS], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if broken.is_empty() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    for (id, status, every) in broken {
        let every = every.map(|every| every.clamp(60, MAX_CHECK_EVERY_SECS));
        let next = every
            .filter(|_| status == GoalStatus::Active.as_str())
            .map(|every| next_check_ms(now_ms, every));
        tx.execute(
            "UPDATE goals SET check_every_secs = ?2, next_check_ms = ?3 WHERE id = ?1",
            params![id, every, next],
        )?;
    }
    tx.commit()
}

#[cfg(feature = "aletheia")]
/// The notes of a plan as a list under `heading`, or nothing.
fn listed(heading: &str, notes: &[Note]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut text = format!("\n\n{heading}:");
    for note in notes {
        text.push_str("\n- ");
        text.push_str(&note.text);
    }
    text
}

#[cfg(feature = "aletheia")]
/// The text of `idea` in the mirror: its title, its body and its newest
/// research notes.
#[must_use]
pub fn idea_text(idea: &Idea) -> String {
    format!(
        "{}\n\n{}{}",
        idea.title,
        idea.body,
        listed("Research", &idea.notes)
    )
}

#[cfg(feature = "aletheia")]
/// The text of `goal` in the mirror: its title, why it matters, where it
/// stands and its newest progress notes.
#[must_use]
pub fn goal_text(goal: &Goal) -> String {
    format!(
        "{}\n\n{}\n\nStatus: {}{}",
        goal.title,
        goal.why,
        goal.status.as_str(),
        listed("Progress", &goal.notes)
    )
}

#[cfg(feature = "aletheia")]
fn documents(
    plans: &Plans,
    kind: crate::aletheia::Mirrored,
) -> std::collections::BTreeMap<String, String> {
    if kind == crate::aletheia::Mirrored::Idea {
        plans
            .ideas
            .iter()
            .map(|idea| (idea.id.to_string(), idea_text(idea)))
            .collect()
    } else {
        plans
            .goals
            .iter()
            .map(|goal| (goal.id.to_string(), goal_text(goal)))
            .collect()
    }
}

impl SqliteStores {
    // One action can change both kinds (accepting a goal closes its
    // idea). Diff the bounded working set, not intermediate SQL steps.
    fn write_plan<T>(
        &self,
        at: Option<i64>,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, Failure>,
    ) -> Result<T, AgentError> {
        #[cfg(not(feature = "aletheia"))]
        {
            let _ = at;
            self.write(f)
        }
        #[cfg(feature = "aletheia")]
        self.write(|tx| {
            use crate::aletheia::{Mirrored, now_ms, plan_notes};
            let Some(scope) = self.capture_scope(Mirrored::Idea) else {
                return f(tx);
            };
            let before = listing(tx, Answered::Skip)?;
            let result = f(tx)?;
            let after = listing(tx, Answered::Skip)?;
            let at = at.unwrap_or_else(now_ms);
            for kind in [Mirrored::Idea, Mirrored::Goal] {
                for change in plan_notes(&documents(&after, kind), &documents(&before, kind)) {
                    kind.enqueue(tx, &scope, &change.name, change.text.as_deref(), at)?;
                }
            }
            Ok(result)
        })
    }

    /// Files an idea for the call `key`. Returns its id.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty text, or when
    /// [`MAX_OPEN_IDEAS`] are open. Returns an error when the store fails.
    pub fn add_idea(
        &self,
        key: &str,
        title: &str,
        body: &str,
        now_ms: i64,
    ) -> Result<i64, AgentError> {
        let title = checked("title", title)?;
        let body = checked("body", body)?;
        self.write_plan(Some(now_ms), |tx| {
            if let Some(id) = keyed(tx, "ideas", key)? {
                return Ok(Ok(id));
            }
            if count(tx, "ideas", "open")? >= MAX_OPEN_IDEAS {
                return Ok(Err(refuse(format!(
                    "{MAX_OPEN_IDEAS} ideas are open. Conclude the ones that you answered, \
                     or ask the owner to drop some, before you file another"
                ))));
            }
            tx.execute(
                "INSERT INTO ideas (title, body, created_ms, key) VALUES (?1, ?2, ?3, ?4)",
                params![title, body, now_ms, key],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?
    }

    /// Adds a research note to the open idea `id`, for the call `key`.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty note, or an idea that is
    /// not open. Returns an error when the store fails.
    pub fn research_idea(
        &self,
        key: &str,
        id: i64,
        note: &str,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        let note = checked("note", note)?;
        self.write_plan(Some(now_ms), |tx| {
            // A retried call landed already, so it answers before the check.
            if keyed(tx, "idea_notes", key)?.is_some() {
                return Ok(Ok(()));
            }
            if status(tx, "ideas", id)?.as_deref() != Some("open") {
                return Ok(Err(refuse(format!("idea {id} is not open"))));
            }
            add_note(tx, "idea_notes", id, key, note, now_ms)?;
            Ok(Ok(()))
        })?
    }

    /// Concludes the open idea `id` with the closing `note`, for the call
    /// `key`. The idea is answered: it leaves the open list, and its row and
    /// notes stay. A retried call succeeds once more.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty note, an idea that is not open,
    /// or an idea with a goal that waits for the owner (issue 141).
    /// Returns an error when the store fails.
    pub fn conclude_idea(
        &self,
        key: &str,
        id: i64,
        note: &str,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        let note = checked("note", note)?;
        self.write_plan(Some(now_ms), |tx| {
            // The note of this call exists: an earlier try concluded it.
            if keyed(tx, "idea_notes", key)?.is_some() {
                return Ok(Ok(()));
            }
            match status(tx, "ideas", id)?.as_deref() {
                Some("open") => {}
                Some("answered") => {
                    return Ok(Err(refuse(format!("idea {id} is answered already"))));
                }
                _ => return Ok(Err(refuse(format!("idea {id} is not open")))),
            }
            let waiting: Option<i64> = tx
                .query_row(
                    "SELECT id FROM goals WHERE idea = ?1 AND status = ?2 ORDER BY id LIMIT 1",
                    params![id, GoalStatus::Proposed.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(goal) = waiting {
                return Ok(Err(refuse(format!(
                    "goal {goal} from idea {id} waits for the owner. The owner decides on \
                     it first"
                ))));
            }
            add_note(tx, "idea_notes", id, key, note, now_ms)?;
            tx.execute(
                "UPDATE ideas SET status = 'answered' WHERE id = ?1",
                params![id],
            )?;
            Ok(Ok(()))
        })?
    }

    /// Reopens the answered idea `id`. Returns whether it was answered.
    /// Only the owner reopens an idea.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when [`MAX_OPEN_IDEAS`] are open. Returns an
    /// error when the store fails.
    pub fn reopen_idea(&self, id: i64) -> Result<bool, AgentError> {
        self.write_plan(None, |tx| {
            if status(tx, "ideas", id)?.as_deref() != Some("answered") {
                return Ok(Ok(false));
            }
            if count(tx, "ideas", "open")? >= MAX_OPEN_IDEAS {
                return Ok(Err(refuse(format!(
                    "{MAX_OPEN_IDEAS} ideas are open. Drop one first"
                ))));
            }
            tx.execute(
                "UPDATE ideas SET status = 'open' WHERE id = ?1",
                params![id],
            )?;
            Ok(Ok(true))
        })?
    }

    /// Drops the open or answered idea `id`, and declines each goal that
    /// waits on it (issue 141). Returns whether it was open or answered.
    /// Only the owner drops an idea.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn drop_idea(&self, id: i64) -> Result<bool, AgentError> {
        self.write_plan(None, |tx| {
            let dropped = tx.execute(
                "UPDATE ideas SET status = 'dropped' WHERE id = ?1 \
                 AND status IN ('open', 'answered')",
                params![id],
            )? == 1;
            if dropped {
                tx.execute(
                    "UPDATE goals SET status = ?3 WHERE idea = ?1 AND status = ?2",
                    params![
                        id,
                        GoalStatus::Proposed.as_str(),
                        GoalStatus::Declined.as_str()
                    ],
                )?;
            }
            Ok(dropped)
        })
    }

    /// Proposes a goal for the call `key`. Returns its id. With `idea`, it
    /// comes from that open idea. The goal waits for the owner.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty text, an interval under
    /// a minute or over [`MAX_CHECK_EVERY_SECS`], an idea that is not
    /// open, or when [`MAX_PROPOSED_GOALS`] wait. Returns an error when
    /// the store fails.
    pub fn propose_goal(
        &self,
        key: &str,
        title: &str,
        why: &str,
        check_every_secs: Option<i64>,
        idea: Option<i64>,
        now_ms: i64,
    ) -> Result<i64, AgentError> {
        let title = checked("title", title)?;
        let why = checked("reason", why)?;
        if check_every_secs.is_some_and(|every| every < 60) {
            return Err(refuse("a check interval is at least one minute"));
        }
        if check_every_secs.is_some_and(|every| every > MAX_CHECK_EVERY_SECS) {
            return Err(refuse(format!(
                "a check interval is at most {MAX_CHECK_EVERY}"
            )));
        }
        self.write_plan(Some(now_ms), |tx| {
            if let Some(id) = keyed(tx, "goals", key)? {
                return Ok(Ok(id));
            }
            if count(tx, "goals", GoalStatus::Proposed.as_str())? >= MAX_PROPOSED_GOALS {
                return Ok(Err(refuse(format!(
                    "{MAX_PROPOSED_GOALS} proposed goals wait for the owner. Wait until \
                     they decide"
                ))));
            }
            if let Some(idea) = idea
                && status(tx, "ideas", idea)?.as_deref() != Some("open")
            {
                return Ok(Err(refuse(format!("idea {idea} is not open"))));
            }
            tx.execute(
                "INSERT INTO goals (title, why, status, check_every_secs, idea, created_ms, key) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    title,
                    why,
                    GoalStatus::Proposed.as_str(),
                    check_every_secs,
                    idea,
                    now_ms,
                    key
                ],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?
    }

    /// Accepts the proposed goal `id` at `now_ms`. Its first check is due
    /// one interval later. It promotes the idea of the goal in each status.
    /// An older store can hold a waiting goal whose idea is answered or
    /// dropped (ADR `a-waiting-goal-keeps-its-idea-open`). Returns whether
    /// it was proposed. Only the owner, or the council for the owner,
    /// accepts.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when [`MAX_ACTIVE_GOALS`] are active. Returns
    /// an error when the store fails.
    pub fn accept_goal(&self, id: i64, now_ms: i64) -> Result<bool, AgentError> {
        self.write_plan(Some(now_ms), |tx| {
            if status(tx, "goals", id)?.as_deref() != Some(GoalStatus::Proposed.as_str()) {
                return Ok(Ok(false));
            }
            if count(tx, "goals", GoalStatus::Active.as_str())? >= MAX_ACTIVE_GOALS {
                return Ok(Err(refuse(format!(
                    "{MAX_ACTIVE_GOALS} goals are active. Drop one first"
                ))));
            }
            tx.execute(
                "UPDATE goals SET status = ?2 WHERE id = ?1",
                params![id, GoalStatus::Active.as_str()],
            )?;
            plan_check(tx, id, now_ms)?;
            tx.execute(
                "UPDATE ideas SET status = 'promoted' \
                 WHERE id = (SELECT idea FROM goals WHERE id = ?1)",
                params![id],
            )?;
            Ok(Ok(true))
        })?
    }

    /// Declines the proposed goal `id`. Returns whether it was proposed.
    /// Its idea stays open. Only the owner declines.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn decline_goal(&self, id: i64) -> Result<bool, AgentError> {
        self.write_plan(None, |tx| {
            move_goal(tx, id, GoalStatus::Proposed, GoalStatus::Declined)
        })
    }

    /// Drops the active goal `id`. Returns whether it was active. Only the
    /// owner drops.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn drop_goal(&self, id: i64) -> Result<bool, AgentError> {
        self.write_plan(None, |tx| {
            move_goal(tx, id, GoalStatus::Active, GoalStatus::Dropped)
        })
    }

    /// Adds a progress note to the active goal `id`, for the call `key`. A
    /// goal with checks has its next check due one interval from now. With
    /// `finished`, the goal is done. A retried call succeeds once more.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty note, or a goal that is
    /// not active. Returns an error when the store fails.
    pub fn goal_progress(
        &self,
        key: &str,
        id: i64,
        note: &str,
        finished: bool,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        let note = checked("note", note)?;
        self.write_plan(Some(now_ms), |tx| {
            // A retried call landed already, so it answers before the check.
            if keyed(tx, "goal_notes", key)?.is_some() {
                return Ok(Ok(()));
            }
            if status(tx, "goals", id)?.as_deref() != Some(GoalStatus::Active.as_str()) {
                return Ok(Err(refuse(format!("goal {id} is not active"))));
            }
            add_note(tx, "goal_notes", id, key, note, now_ms)?;
            // The undo of this call puts the check back.
            tx.execute(
                "UPDATE goal_notes SET before_ms = \
                 (SELECT next_check_ms FROM goals WHERE id = ?1) WHERE key = ?2",
                params![id, key],
            )?;
            if finished {
                move_goal(tx, id, GoalStatus::Active, GoalStatus::Done)?;
            } else {
                plan_check(tx, id, now_ms)?;
            }
            Ok(Ok(()))
        })?
    }

    /// Takes back the idea `id` that the call `key` filed: the idea is
    /// dropped. Its row stays, so a late try of the call files nothing.
    ///
    /// An idea that has a note, or a goal that waits, stays. So does one
    /// that is answered or promoted.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn undo_idea(&self, key: &str, id: i64) -> Result<Step, AgentError> {
        self.write_plan(None, |tx| {
            let filed = match status_of_call(tx, "ideas", id, key)?.as_deref() {
                Some("open") => Filed::Waiting,
                Some("dropped") | None => Filed::Withdrawn,
                Some(_) => Filed::Decided,
            };
            let built_on = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM idea_notes WHERE idea = ?1) \
                 OR EXISTS (SELECT 1 FROM goals WHERE idea = ?1 AND status = ?2)",
                params![id, GoalStatus::Proposed.as_str()],
                |row| row.get(0),
            )?;
            let step = withdraw(filed, built_on);
            if step == Step::Apply {
                tx.execute(
                    "UPDATE ideas SET status = 'dropped' WHERE id = ?1",
                    params![id],
                )?;
            }
            Ok(step)
        })
    }

    /// Takes back the goal `id` that the call `key` proposed: the goal is
    /// declined, and its idea stays open. A goal that the owner accepted
    /// stays.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn undo_goal(&self, key: &str, id: i64) -> Result<Step, AgentError> {
        self.write_plan(None, |tx| {
            let found = status_of_call(tx, "goals", id, key)?;
            let filed = match found.as_deref().map(GoalStatus::parse) {
                Some(Some(GoalStatus::Proposed)) => Filed::Waiting,
                Some(Some(GoalStatus::Declined)) | None => Filed::Withdrawn,
                Some(_) => Filed::Decided,
            };
            // Only an active goal takes a note, so nothing names a goal
            // that waits.
            let step = withdraw(filed, false);
            if step == Step::Apply {
                move_goal(tx, id, GoalStatus::Proposed, GoalStatus::Declined)?;
            }
            Ok(step)
        })
    }

    /// Takes back the note that the call `key` wrote on the idea `id`. When
    /// that note concluded the idea, the idea is open again, if
    /// [`MAX_OPEN_IDEAS`] leaves room.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn undo_idea_note(&self, key: &str, id: i64) -> Result<Step, AgentError> {
        self.write_plan(None, |tx| {
            let note = note_of_call(tx, "idea_notes", id, key)?;
            let answered = status(tx, "ideas", id)?.as_deref() == Some("answered");
            let ended = note.is_some_and(|(note, newest)| ended_by(answered, note, newest));
            let open = count(tx, "ideas", "open")?;
            let step = take_note(note.is_some(), ended, open, MAX_OPEN_IDEAS);
            if step == Step::Apply {
                tx.execute("DELETE FROM idea_notes WHERE key = ?1", params![key])?;
                if ended {
                    tx.execute(
                        "UPDATE ideas SET status = 'open' WHERE id = ?1",
                        params![id],
                    )?;
                }
            }
            Ok(step)
        })
    }

    /// Takes back the note that the call `key` wrote on the goal `id`. When
    /// that note finished the goal, the goal is active again, if
    /// [`MAX_ACTIVE_GOALS`] leaves room.
    ///
    /// The next check goes back to its time before the note. A time that
    /// passed since is due at once. A check that a later note moved stays,
    /// and so does a goal that the owner dropped.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn undo_goal_note(&self, key: &str, id: i64, now_ms: i64) -> Result<Step, AgentError> {
        self.write_plan(Some(now_ms), |tx| {
            let note = note_of_call(tx, "goal_notes", id, key)?;
            let stands = status(tx, "goals", id)?.and_then(|text| GoalStatus::parse(&text));
            let done = stands == Some(GoalStatus::Done);
            let ended = note.is_some_and(|(note, newest)| ended_by(done, note, newest));
            let active = count(tx, "goals", GoalStatus::Active.as_str())?;
            let step = take_note(note.is_some(), ended, active, MAX_ACTIVE_GOALS);
            if step != Step::Apply {
                return Ok(step);
            }
            let before: Option<i64> = tx.query_row(
                "SELECT before_ms FROM goal_notes WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )?;
            tx.execute("DELETE FROM goal_notes WHERE key = ?1", params![key])?;
            if ended {
                move_goal(tx, id, GoalStatus::Done, GoalStatus::Active)?;
            }
            let last = note.is_some_and(|(note, newest)| note == newest);
            if ended || (last && stands == Some(GoalStatus::Active)) {
                // A note from before schema 45 does not know the check. A
                // goal with an interval always has one, so it is planned
                // from now.
                plan_check(tx, id, now_ms)?;
                if before.is_some() {
                    tx.execute(
                        "UPDATE goals SET next_check_ms = ?2 WHERE id = ?1",
                        params![id, before],
                    )?;
                }
            }
            Ok(step)
        })
    }

    /// The active goals whose check is due at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn due_goals(&self, now_ms: i64) -> Result<Vec<i64>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id FROM goals WHERE status = 'active' AND next_check_ms <= ?1 \
                 ORDER BY next_check_ms, id",
            )?;
            let ids = statement.query_map(params![now_ms], |row| row.get(0))?;
            Ok(ids.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Whether a heartbeat at `now_ms` has work: a goal is due, or, with
    /// `research`, an idea is open. This is the precheck of each heartbeat,
    /// so it runs at every tick of an idle daemon.
    ///
    /// It runs two statements, and each stops at the first row that answers
    /// it. It reads no listing and no note (ADR `sql-profiling`).
    ///
    /// A failed read of the due goals answers `true`, so the tick runs and
    /// says why.
    #[must_use]
    pub fn heartbeat_has_work(&self, now_ms: i64, research: bool) -> bool {
        let due = self.due_goals(now_ms).map(|due| !due.is_empty());
        due.unwrap_or(true) || (research && self.idea_open().unwrap_or(false))
    }

    /// Whether an idea is open.
    fn idea_open(&self) -> Result<bool, AgentError> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM ideas WHERE status = 'open')",
                [],
                |row| row.get(0),
            )?)
        })
    }

    /// The active and proposed goals and the open ideas, each with its
    /// newest notes, as [`Self::plans`] lists them.
    ///
    /// The read runs four statements: the goals, the open ideas, the notes
    /// of the goals and the notes of the ideas. It reads no answered idea,
    /// so its cost does not grow with them (ADR `sql-profiling`).
    ///
    /// The mirror of the plans reads it at each recall and connect. The
    /// read of the agenda and the council read it too. None of them shows
    /// an answered idea, so the read leaves them out.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn current_plans(&self) -> Result<Current, AgentError> {
        self.read(|conn| {
            let plans = listing(conn, Answered::Skip)?;
            Ok(Current {
                goals: plans.goals,
                ideas: plans.ideas,
            })
        })
    }

    /// The active and proposed goals, the open ideas and the newest
    /// answered ones, each with its newest notes.
    ///
    /// The read runs five statements, however many goals and ideas it
    /// lists: the goals, the open ideas, the answered ideas, then the notes
    /// of all the goals and the notes of all the ideas (ADR
    /// `sql-profiling`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn plans(&self) -> Result<Plans, AgentError> {
        self.read(|conn| listing(conn, Answered::List))
    }
}

/// Whether a read of the plans lists the newest answered ideas.
#[derive(Debug, Clone, Copy)]
enum Answered {
    List,
    Skip,
}

/// The goals and the open ideas, and the newest answered ideas when
/// `answered` lists them, each with its newest notes.
fn listing(conn: &rusqlite::Connection, answered: Answered) -> Result<Plans, Failure> {
    let mut statement = conn.prepare(
        "SELECT id, status, title, why, check_every_secs, next_check_ms, idea, \
         created_ms FROM goals WHERE status IN ('active', 'proposed') \
         ORDER BY status = 'proposed', next_check_ms IS NULL, next_check_ms, id",
    )?;
    let mut goals = statement
        .query_map([], |row| {
            let status: String = row.get(1)?;
            Ok(Goal {
                id: row.get(0)?,
                status: GoalStatus::parse(&status).unwrap_or(GoalStatus::Proposed),
                title: row.get(2)?,
                why: row.get(3)?,
                check_every_secs: row.get(4)?,
                next_check_ms: row.get(5)?,
                idea: row.get(6)?,
                created_ms: row.get(7)?,
                notes: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let ideas = |query: &str| -> rusqlite::Result<Vec<Idea>> {
        let mut statement = conn.prepare(query)?;
        statement
            .query_map([], |row| {
                Ok(Idea {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    body: row.get(2)?,
                    created_ms: row.get(3)?,
                    notes: Vec::new(),
                })
            })?
            .collect()
    };
    let mut open =
        ideas("SELECT id, title, body, created_ms FROM ideas WHERE status = 'open' ORDER BY id")?;
    // The closing note is the newest note of an answered idea, so its
    // time orders the list.
    let mut answered = match answered {
        Answered::List => ideas(&format!(
            "SELECT id, title, body, created_ms FROM ideas WHERE status = 'answered' \
             ORDER BY (SELECT MAX(id) FROM idea_notes WHERE idea = ideas.id) DESC, id DESC \
             LIMIT {LISTED_ANSWERED}"
        ))?,
        Answered::Skip => Vec::new(),
    };
    let mut goal_notes = newest_notes(conn, Notes::Goal, goals.iter().map(|goal| goal.id))?;
    for goal in &mut goals {
        goal.notes = goal_notes.remove(&goal.id).unwrap_or_default();
    }
    let mut idea_notes = newest_notes(
        conn,
        Notes::Idea,
        open.iter().chain(&answered).map(|idea| idea.id),
    )?;
    for idea in open.iter_mut().chain(&mut answered) {
        idea.notes = idea_notes.remove(&idea.id).unwrap_or_default();
    }
    Ok(Plans {
        goals,
        ideas: open,
        answered,
    })
}

/// The notes of goals, or of ideas.
#[derive(Debug, Clone, Copy)]
enum Notes {
    Goal,
    Idea,
}

/// The newest [`LISTED_NOTES`] notes of each of `owners`, oldest first, in
/// one statement. An owner with no notes has no entry.
///
/// The statement walks the owners as a JSON array. For each one it finds
/// the id of its fifth newest note, and reads its notes from that id up,
/// through the index on the owner and the id. So it reads the notes that
/// it answers, and no older ones.
///
/// The statement has no `ORDER BY`. SQLite cannot know the order of the
/// rows of `json_each`, so an order on the owner and the id sorts every
/// row in a temporary B-tree. Each owner keeps its own list here, so the
/// read orders the few notes of each owner by id instead.
fn newest_notes(
    conn: &rusqlite::Connection,
    notes: Notes,
    owners: impl Iterator<Item = i64>,
) -> rusqlite::Result<std::collections::HashMap<i64, Vec<Note>>> {
    let owners: Vec<i64> = owners.collect();
    let mut found = std::collections::HashMap::with_capacity(owners.len());
    if owners.is_empty() {
        return Ok(found);
    }
    let (table, column) = match notes {
        Notes::Goal => ("goal_notes", "goal"),
        Notes::Idea => ("idea_notes", "idea"),
    };
    let mut statement = conn.prepare_cached(&format!(
        "SELECT n.{column}, n.id, n.at_ms, n.text \
         FROM json_each(?1) AS j CROSS JOIN {table} AS n \
         WHERE n.{column} = j.value \
         AND n.id >= coalesce((SELECT m.id FROM {table} AS m WHERE m.{column} = j.value \
                               ORDER BY m.id DESC LIMIT 1 OFFSET ?2 - 1), 0)"
    ))?;
    let array = serde_json::to_string(&owners)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    let mut rows = statement.query(params![array, LISTED_NOTES])?;
    let mut read: std::collections::HashMap<i64, Vec<(i64, Note)>> =
        std::collections::HashMap::with_capacity(owners.len());
    while let Some(row) = rows.next()? {
        read.entry(row.get::<_, i64>(0)?).or_default().push((
            row.get(1)?,
            Note {
                at_ms: row.get(2)?,
                text: row.get(3)?,
            },
        ));
    }
    for (owner, mut notes) in read {
        notes.sort_unstable_by_key(|(id, _)| *id);
        found.insert(owner, notes.into_iter().map(|(_, note)| note).collect());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The read of the notes of one owner before the batched read: the
    /// newest [`LISTED_NOTES`], oldest first.
    fn notes_alone(conn: &rusqlite::Connection, notes: Notes, owner: i64) -> Vec<Note> {
        let (table, column) = match notes {
            Notes::Goal => ("goal_notes", "goal"),
            Notes::Idea => ("idea_notes", "idea"),
        };
        let mut statement = conn
            .prepare(&format!(
                "SELECT at_ms, text FROM (SELECT id, at_ms, text FROM {table} \
                 WHERE {column} = ?1 ORDER BY id DESC LIMIT ?2) ORDER BY id"
            ))
            .unwrap();
        statement
            .query_map(params![owner, LISTED_NOTES], |row| {
                Ok(Note {
                    at_ms: row.get(0)?,
                    text: row.get(1)?,
                })
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    proptest::proptest! {
        /// The batched read answers, for each owner, what a read of that
        /// owner alone answers: owners with no notes, with fewer notes than
        /// the cap and with more, notes of owners outside the list, equal
        /// times, and owners in any order.
        #[test]
        fn the_batched_notes_match_the_read_of_each_owner(
            writes in proptest::collection::vec((0_i64..8, 0_i64..4), 0..80),
            owners in proptest::collection::btree_set(0_i64..10, 0..10),
            goal in proptest::bool::ANY,
            reversed in proptest::bool::ANY,
        ) {
            let notes = if goal { Notes::Goal } else { Notes::Idea };
            let (table, column) = match notes {
                Notes::Goal => ("goal_notes", "goal"),
                Notes::Idea => ("idea_notes", "idea"),
            };
            let stores = stores();
            stores
                .write(|tx| {
                    for (n, (owner, at)) in writes.iter().enumerate() {
                        tx.execute(
                            &format!("INSERT INTO {table} ({column}, text, at_ms) VALUES (?1, ?2, ?3)"),
                            params![owner, format!("note {n}"), at],
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
            let mut owners: Vec<i64> = owners.into_iter().collect();
            if reversed {
                owners.reverse();
            }
            stores
                .read(|conn| {
                    let mut batched = newest_notes(conn, notes, owners.iter().copied())?;
                    for owner in &owners {
                        let alone = notes_alone(conn, notes, *owner);
                        let got = batched.remove(owner).unwrap_or_default();
                        assert_eq!(got, alone, "owner {owner}");
                    }
                    assert!(batched.is_empty(), "notes of owners outside the list: {batched:?}");
                    Ok(())
                })
                .unwrap();
        }

        /// The precheck answers what the precheck that read the whole plans
        /// listing answered: open, researched, answered, reopened and
        /// dropped ideas, goals that wait, are active, are done or are
        /// dropped, goals with no check interval, checks at every moment,
        /// and research on and off.
        #[test]
        fn the_precheck_matches_the_read_of_the_listing(
            ops in proptest::collection::vec((0_u8..10, 1_i64..7, 0_i64..12), 0..40),
            now in -1_i64..30,
            research in proptest::bool::ANY,
        ) {
            const STEP: i64 = 1_000;
            let stores = stores();
            for (n, (op, target, at)) in ops.iter().copied().enumerate() {
                let key = format!("k{n}");
                let at = at * STEP;
                // A refusal is part of the history, so the result is not
                // read.
                let _ = match op {
                    0 => stores.add_idea(&key, "Idea", "Why.", at).map(drop),
                    1 => stores.research_idea(&key, target, "Note.", at),
                    2 => stores.conclude_idea(&key, target, "Answered.", at),
                    3 => stores.reopen_idea(target).map(drop),
                    4 => stores.drop_idea(target).map(drop),
                    5 => stores
                        .propose_goal(&key, "Goal", "Why.", (target % 3 != 0).then_some(target), None, at)
                        .map(drop),
                    6 => stores.accept_goal(target, at).map(drop),
                    7 => stores.goal_progress(&key, target, "Check.", false, at),
                    8 => stores.goal_progress(&key, target, "Done.", true, at),
                    _ => stores.drop_goal(target).map(drop),
                };
            }
            let now = now * STEP;
            let listing = !stores.due_goals(now).unwrap().is_empty()
                || (research && !stores.plans().unwrap().ideas.is_empty());
            proptest::prop_assert_eq!(stores.heartbeat_has_work(now, research), listing);
        }
    }

    proptest::proptest! {
        /// The current plans are the goals and the open ideas of the whole
        /// listing, notes and order included: open, researched, answered,
        /// reopened and dropped ideas, goals that wait, are active, are
        /// done or are dropped, goals with no check interval, and equal
        /// times.
        #[test]
        fn the_current_plans_match_the_listing(
            ops in proptest::collection::vec((0_u8..10, 1_i64..7, 0_i64..12), 0..60),
        ) {
            let stores = stores();
            for (n, (op, target, at)) in ops.iter().copied().enumerate() {
                let key = format!("k{n}");
                // A refusal is part of the history, so the result is not
                // read.
                let _ = match op {
                    0 => stores.add_idea(&key, "Idea", "Why.", at).map(drop),
                    1 => stores.research_idea(&key, target, &format!("Note {n}."), at),
                    2 => stores.conclude_idea(&key, target, "Answered.", at),
                    3 => stores.reopen_idea(target).map(drop),
                    4 => stores.drop_idea(target).map(drop),
                    5 => stores
                        .propose_goal(&key, "Goal", "Why.", (target % 3 != 0).then_some(target), None, at)
                        .map(drop),
                    6 => stores.accept_goal(target, at).map(drop),
                    7 => stores.goal_progress(&key, target, &format!("Check {n}."), false, at),
                    8 => stores.goal_progress(&key, target, "Done.", true, at),
                    _ => stores.drop_goal(target).map(drop),
                };
            }
            let plans = stores.plans().unwrap();
            let current = stores.current_plans().unwrap();
            proptest::prop_assert_eq!(current.goals, plans.goals);
            proptest::prop_assert_eq!(current.ideas, plans.ideas);
        }
    }

    proptest::proptest! {
        /// The idea of a waiting goal is never answered or dropped, and
        /// the idea of an accepted goal is promoted (issue 141). The ops mix owner and assistant
        /// calls in any order. So the assistant tries to conclude an idea,
        /// and the owner drops or reopens it, while a goal from it waits.
        #[test]
        fn the_idea_of_a_goal_follows_the_goal(
            ops in proptest::collection::vec((0_u8..9, 1_i64..4), 0..40),
        ) {
            let stores = stores();
            for (n, (op, target)) in ops.iter().copied().enumerate() {
                let key = format!("k{n}");
                // A refusal is part of the history, so the result is not
                // read.
                let _ = match op {
                    0 => stores.add_idea(&key, "Idea", "Why.", 0).map(drop),
                    1 => stores.conclude_idea(&key, target, "Answered.", 0),
                    2 => stores.reopen_idea(target).map(drop),
                    3 => stores.drop_idea(target).map(drop),
                    4 => stores.propose_goal(&key, "Goal", "Why.", None, Some(target), 0).map(drop),
                    5 => stores.accept_goal(target, 0).map(drop),
                    6 => stores.decline_goal(target).map(drop),
                    7 => stores.goal_progress(&key, target, "Done.", true, 0),
                    _ => stores.drop_goal(target).map(drop),
                };
                let stray: i64 = stores
                    .read(|db| {
                        Ok(db.query_row(
                            "SELECT COUNT(*) FROM goals JOIN ideas ON ideas.id = goals.idea \
                             WHERE (goals.status = 'proposed' \
                             AND ideas.status IN ('answered', 'dropped')) \
                             OR (goals.status IN ('active', 'done', 'dropped') \
                             AND ideas.status != 'promoted')",
                            [],
                            |row| row.get(0),
                        )?)
                    })
                    .unwrap();
                proptest::prop_assert_eq!(stray, 0, "after op {} on {}", op, target);
            }
        }
    }

    fn stores() -> SqliteStores {
        SqliteStores::open_in_memory().unwrap()
    }

    fn refused<T: std::fmt::Debug>(result: Result<T, AgentError>) {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Tool);
    }

    #[test]
    fn an_idea_is_researched_proposed_and_accepted() {
        let stores = stores();
        let idea = stores
            .add_idea("k1", "Watch the docs", "Links rot on the docs site.", 1_000)
            .unwrap();
        stores
            .research_idea("k2", idea, "Found 3 broken links.", 2_000)
            .unwrap();
        let goal = stores
            .propose_goal(
                "k3",
                "Fix the docs links",
                "Readers hit dead ends.",
                Some(3_600),
                Some(idea),
                3_000,
            )
            .unwrap();
        // A proposal changes nothing yet: the idea is open, nothing is due.
        let plans = stores.plans().unwrap();
        assert_eq!(plans.ideas.len(), 1);
        assert_eq!(
            plans.ideas[0].notes,
            [Note {
                at_ms: 2_000,
                text: String::from("Found 3 broken links."),
            }]
        );
        assert_eq!(plans.goals[0].status, GoalStatus::Proposed);
        assert_eq!(plans.goals[0].next_check_ms, None);
        assert_eq!(stores.due_goals(i64::MAX).unwrap(), Vec::<i64>::new());
        refused(stores.goal_progress("k4", goal, "early", false, 4_000));

        assert!(stores.accept_goal(goal, 10_000).unwrap());
        assert!(!stores.accept_goal(goal, 11_000).unwrap(), "once");
        let plans = stores.plans().unwrap();
        assert_eq!(plans.ideas, [], "an accepted goal promotes its idea");
        assert_eq!(plans.goals[0].status, GoalStatus::Active);
        assert_eq!(plans.goals[0].idea, Some(idea));
        assert_eq!(plans.goals[0].next_check_ms, Some(3_610_000));
        refused(stores.research_idea("k5", idea, "late", 12_000));
    }

    proptest::proptest! {
        /// The kernel is the exact sum, held in the bounds of an `i64`, and
        /// never before now. Verus proves the same in `goal_check.rs`.
        #[test]
        fn the_next_check_is_the_held_sum(now in proptest::num::i64::ANY, every in proptest::num::i64::ANY) {
            let exact = i128::from(now) + i128::from(every) * 1_000;
            let held = exact.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
            let next = next_check_ms(now, every);
            proptest::prop_assert_eq!(i128::from(next), held);
            if every >= 0 {
                proptest::prop_assert!(next >= now);
            }
        }
    }

    /// One year, in seconds. The tests use a literal, so they also check
    /// the value of the bound.
    const YEAR_SECS: i64 = 365 * 24 * 60 * 60;

    #[test]
    fn a_check_interval_over_one_year_is_refused() {
        let stores = stores();
        // Issue #140: the tool saturates `minutes * 60` to `i64::MAX`.
        refused(stores.propose_goal("a", "G", "w", Some(i64::MAX), None, 0));
        refused(stores.propose_goal("b", "G", "w", Some(YEAR_SECS + 1), None, 0));
        let goal = stores
            .propose_goal("c", "G", "w", Some(YEAR_SECS), None, 0)
            .unwrap();
        assert!(stores.accept_goal(goal, 1_000).unwrap());
        let plans = stores.plans().unwrap();
        assert_eq!(plans.goals[0].check_every_secs, Some(YEAR_SECS));
        assert_eq!(
            plans.goals[0].next_check_ms,
            Some(1_000 + YEAR_SECS * 1_000)
        );
    }

    #[test]
    fn the_next_check_never_overflows_into_a_real() {
        let stores = stores();
        let goal = stores
            .propose_goal("a", "G", "w", Some(YEAR_SECS), None, 0)
            .unwrap();
        // An accept near the end of time holds the next check at the bound.
        assert!(stores.accept_goal(goal, i64::MAX - 1).unwrap());
        assert_eq!(
            stores.plans().unwrap().goals[0].next_check_ms,
            Some(i64::MAX)
        );
        // A progress note moves the check in the same way.
        stores
            .goal_progress("b", goal, "Checked.", false, i64::MAX - 2)
            .unwrap();
        assert_eq!(
            stores.plans().unwrap().goals[0].next_check_ms,
            Some(i64::MAX)
        );
        assert_eq!(stores.due_goals(i64::MAX).unwrap(), [goal]);
    }

    #[test]
    fn an_open_repairs_the_goals_that_an_older_build_broke() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        drop(SqliteStores::open(&path).unwrap());
        // An older build stored these rows (issue #140):
        // 1. An active goal whose next check overflowed into a REAL.
        // 2. A proposed goal with an interval far over the bound.
        // 3. An active goal over the bound whose sum did not overflow. Its
        //    next check is centuries away.
        // 4. An active goal whose interval is a REAL.
        // 5. A goal in bounds. It keeps its values.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO goals (id, title, why, status, check_every_secs, next_check_ms, created_ms) \
             VALUES (1, 'Overflowed', 'w', 'active', 12000000000000000, 1.2e19, 0), \
                    (2, 'Proposed', 'w', 'proposed', 12000000000000000, NULL, 0), \
                    (3, 'Far', 'w', 'active', 10000000000, 10000000000000, 0), \
                    (4, 'Real', 'w', 'active', 1.0e30, 1.0e33, 0), \
                    (5, 'Fine', 'w', 'active', 60, 5000, 0);",
        )
        .unwrap();
        drop(conn);

        let before = crate::sql_profile::now_ms();
        let stores = SqliteStores::open(&path).unwrap();
        let after = crate::sql_profile::now_ms();
        let goals = stores.plans().unwrap().goals;
        let goal = |id: i64| goals.iter().find(|goal| goal.id == id).unwrap();
        let due = before + YEAR_SECS * 1_000..=after + YEAR_SECS * 1_000;
        for id in [1, 3, 4] {
            assert_eq!(goal(id).check_every_secs, Some(YEAR_SECS), "goal {id}");
            let next = goal(id).next_check_ms.unwrap();
            assert!(due.contains(&next), "goal {id} is due in one year: {next}");
        }
        assert_eq!(goal(2).check_every_secs, Some(YEAR_SECS));
        assert_eq!(goal(2).next_check_ms, None, "a proposal has no check yet");
        assert_eq!(
            (goal(5).check_every_secs, goal(5).next_check_ms),
            (Some(60), Some(5_000))
        );
    }

    #[test]
    fn a_repair_of_a_sound_store_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        let goal = stores
            .propose_goal("a", "G", "w", Some(YEAR_SECS), None, 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        drop(stores);
        let conn = rusqlite::Connection::open(&path).unwrap();
        repair_goals(&conn, 1_000).unwrap();
        assert_eq!(conn.total_changes(), 0);
    }

    #[test]
    fn a_declined_goal_leaves_its_idea_open() {
        let stores = stores();
        let idea = stores.add_idea("i", "I", "b", 0).unwrap();
        let goal = stores
            .propose_goal("g", "G", "w", None, Some(idea), 0)
            .unwrap();
        assert!(stores.decline_goal(goal).unwrap());
        assert!(!stores.accept_goal(goal, 1).unwrap());
        let plans = stores.plans().unwrap();
        assert_eq!(plans.goals, []);
        assert_eq!(plans.ideas.len(), 1);
    }

    /// The status of the row `id` of `table`, read raw.
    fn status_of(stores: &SqliteStores, table: &str, id: i64) -> String {
        stores
            .write(|tx| Ok(status(tx, table, id)?.unwrap_or_default()))
            .unwrap()
    }

    // Issue 141: the assistant cannot conclude an idea while a goal from it
    // waits. The owner decides on the goal first.
    #[test]
    fn an_idea_with_a_waiting_goal_is_not_concluded() {
        let stores = stores();
        let idea = stores.add_idea("i", "I", "b", 0).unwrap();
        let goal = stores
            .propose_goal("g", "G", "w", None, Some(idea), 0)
            .unwrap();
        let error = stores.conclude_idea("c1", idea, "No goal.", 1).unwrap_err();
        assert!(
            error.to_string().contains(&format!("goal {goal}")),
            "{error}"
        );
        assert_eq!(status_of(&stores, "ideas", idea), "open");
        assert_eq!(stores.plans().unwrap().ideas[0].notes, [], "no note");

        assert!(stores.decline_goal(goal).unwrap());
        stores.conclude_idea("c2", idea, "No goal.", 2).unwrap();
        assert_eq!(status_of(&stores, "ideas", idea), "answered");
    }

    // Issue 141: an owner who drops an idea declines each goal that waits
    // on it. So no accept, by the owner or the council, starts it later.
    #[test]
    fn a_dropped_idea_declines_its_waiting_goals() {
        let stores = stores();
        let idea = stores.add_idea("i", "I", "b", 0).unwrap();
        let other = stores.add_idea("j", "J", "b", 0).unwrap();
        let first = stores
            .propose_goal("g1", "G1", "w", None, Some(idea), 0)
            .unwrap();
        let second = stores
            .propose_goal("g2", "G2", "w", None, Some(idea), 0)
            .unwrap();
        let kept = stores
            .propose_goal("g3", "G3", "w", None, Some(other), 0)
            .unwrap();
        let active = stores.propose_goal("g4", "G4", "w", None, None, 0).unwrap();
        stores.accept_goal(active, 0).unwrap();

        assert!(stores.drop_idea(idea).unwrap());
        assert_eq!(status_of(&stores, "goals", first), "declined");
        assert_eq!(status_of(&stores, "goals", second), "declined");
        assert_eq!(status_of(&stores, "goals", kept), "proposed");
        assert_eq!(status_of(&stores, "goals", active), "active");
        assert!(!stores.accept_goal(first, 1).unwrap());
        assert_eq!(status_of(&stores, "ideas", idea), "dropped");
    }

    // An older store can hold a waiting goal whose idea is answered or
    // dropped. An accept promotes the idea in each status.
    #[test]
    fn an_accept_promotes_the_idea_of_an_older_row() {
        let stores = stores();
        let answered = stores.add_idea("a", "A", "b", 0).unwrap();
        let dropped = stores.add_idea("b", "B", "b", 0).unwrap();
        let first = stores
            .propose_goal("g1", "G1", "w", None, Some(answered), 0)
            .unwrap();
        let second = stores
            .propose_goal("g2", "G2", "w", None, Some(dropped), 0)
            .unwrap();
        stores
            .write(|tx| {
                tx.execute(
                    "UPDATE ideas SET status = CASE id WHEN ?1 THEN 'answered' ELSE 'dropped' END \
                     WHERE id IN (?1, ?2)",
                    params![answered, dropped],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(stores.accept_goal(first, 1).unwrap());
        assert!(stores.accept_goal(second, 1).unwrap());
        assert_eq!(status_of(&stores, "ideas", answered), "promoted");
        assert_eq!(status_of(&stores, "ideas", dropped), "promoted");
        let plans = stores.plans().unwrap();
        assert_eq!(plans.answered, [], "the idea leaves Answered");
        assert!(!stores.reopen_idea(answered).unwrap(), "no Reopen");
    }

    #[test]
    fn a_retried_call_adds_one_row() {
        let stores = stores();
        let first = stores.add_idea("same", "A", "b", 1).unwrap();
        assert_eq!(stores.add_idea("same", "A", "b", 2).unwrap(), first);
        stores.research_idea("note", first, "n", 3).unwrap();
        stores.research_idea("note", first, "n", 4).unwrap();
        let goal = stores.propose_goal("g", "G", "w", None, None, 5).unwrap();
        assert_eq!(
            stores.propose_goal("g", "G", "w", None, None, 6).unwrap(),
            goal
        );
        let plans = stores.plans().unwrap();
        assert_eq!(plans.ideas[0].notes.len(), 1);
        assert_eq!(plans.goals.len(), 1);
    }

    // A restart can start a call again after it landed (issue #474). The
    // second run answers as the first did, even though the first moved
    // the goal or the idea on.
    #[test]
    fn a_retried_call_after_its_own_move_answers_again() {
        let stores = stores();
        let goal = stores.propose_goal("g", "G", "w", None, None, 0).unwrap();
        stores.accept_goal(goal, 0).unwrap();
        stores
            .goal_progress("done", goal, "shipped", true, 1)
            .unwrap();
        stores
            .goal_progress("done", goal, "shipped", true, 2)
            .unwrap();
        let idea = stores.add_idea("i", "I", "b", 0).unwrap();
        stores.research_idea("look", idea, "found it", 1).unwrap();
        stores.conclude_idea("close", idea, "answered", 2).unwrap();
        stores.research_idea("look", idea, "found it", 3).unwrap();
        // A new call on the moved rows is still refused.
        refused(stores.goal_progress("late", goal, "more", false, 3));
        refused(stores.research_idea("late", idea, "more", 4));
        let notes: i64 = stores
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT (SELECT COUNT(*) FROM goal_notes) + (SELECT COUNT(*) FROM idea_notes)",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(notes, 3);
    }

    #[test]
    fn progress_moves_the_next_check_and_a_finished_goal_is_gone() {
        let stores = stores();
        let checked = stores
            .propose_goal("a", "Checked", "w", Some(60), None, 0)
            .unwrap();
        let plain = stores
            .propose_goal("b", "Plain", "w", None, None, 0)
            .unwrap();
        stores.accept_goal(checked, 0).unwrap();
        stores.accept_goal(plain, 0).unwrap();
        assert_eq!(stores.due_goals(59_999).unwrap(), Vec::<i64>::new());
        assert_eq!(stores.due_goals(60_000).unwrap(), [checked]);
        stores
            .goal_progress("c", checked, "all fine", false, 70_000)
            .unwrap();
        assert_eq!(stores.due_goals(129_999).unwrap(), Vec::<i64>::new());
        assert_eq!(stores.due_goals(130_000).unwrap(), [checked]);

        stores
            .goal_progress("d", checked, "shipped", true, 80_000)
            .unwrap();
        assert_eq!(stores.due_goals(i64::MAX).unwrap(), Vec::<i64>::new());
        refused(stores.goal_progress("e", checked, "late", false, 90_000));
        assert!(stores.drop_goal(plain).unwrap());
        assert!(!stores.drop_goal(plain).unwrap());
        assert_eq!(stores.plans().unwrap().goals, []);
    }

    #[test]
    fn a_concluded_idea_leaves_the_open_list_and_the_owner_can_reopen_it() {
        let stores = stores();
        let first = stores.add_idea("a", "First", "b", 0).unwrap();
        let second = stores.add_idea("b", "Second", "b", 0).unwrap();
        stores.research_idea("n", first, "Looked.", 1).unwrap();
        refused(stores.conclude_idea("c0", first, "  ", 2));
        stores
            .conclude_idea("c1", first, "Answered: no goal.", 2)
            .unwrap();
        // A retry of the same call succeeds and adds no note.
        stores
            .conclude_idea("c1", first, "Answered: no goal.", 3)
            .unwrap();
        let plans = stores.plans().unwrap();
        assert_eq!(
            plans.ideas.iter().map(|idea| idea.id).collect::<Vec<_>>(),
            [second]
        );
        assert_eq!(plans.answered.len(), 1);
        assert_eq!(plans.answered[0].id, first);
        assert_eq!(
            plans.answered[0]
                .notes
                .iter()
                .map(|note| note.text.as_str())
                .collect::<Vec<_>>(),
            ["Looked.", "Answered: no goal."]
        );

        // An answered idea takes no note, no second conclusion and no goal.
        refused(stores.research_idea("n2", first, "late", 4));
        let again = stores.conclude_idea("c2", first, "again", 4).unwrap_err();
        assert!(again.to_string().contains("answered already"), "{again}");
        refused(stores.propose_goal("g", "G", "w", None, Some(first), 4));
        refused(stores.conclude_idea("c3", 999, "none", 4));

        // The last concluded comes first.
        stores.conclude_idea("c4", second, "Done too.", 5).unwrap();
        let answered: Vec<i64> = stores
            .plans()
            .unwrap()
            .answered
            .iter()
            .map(|idea| idea.id)
            .collect();
        assert_eq!(answered, [second, first]);

        // The owner reopens it, and the assistant works on it again.
        assert!(stores.reopen_idea(first).unwrap());
        assert!(!stores.reopen_idea(first).unwrap(), "once");
        stores.research_idea("n3", first, "More.", 6).unwrap();
        let plans = stores.plans().unwrap();
        assert_eq!(plans.ideas[0].id, first);
        assert_eq!(plans.answered.len(), 1);

        // The owner drops an answered idea as well as an open one.
        assert!(stores.drop_idea(second).unwrap());
        assert!(!stores.reopen_idea(second).unwrap());
        assert_eq!(stores.plans().unwrap().answered, []);
    }

    #[test]
    fn an_answered_idea_frees_a_place_and_a_reopen_respects_the_cap() {
        let stores = stores();
        for n in 0..MAX_OPEN_IDEAS {
            stores.add_idea(&format!("i{n}"), "I", "b", 0).unwrap();
        }
        refused(stores.add_idea("over", "I", "b", 0));
        stores.conclude_idea("c", 1, "Answered.", 1).unwrap();
        stores.add_idea("room", "I", "b", 0).unwrap();
        refused(stores.reopen_idea(1));
        for n in 0..=LISTED_ANSWERED {
            stores
                .conclude_idea(&format!("d{n}"), n + 2, "Answered.", n + 2)
                .unwrap();
        }
        let answered = stores.plans().unwrap().answered;
        assert_eq!(answered.len(), usize::try_from(LISTED_ANSWERED).unwrap());
        assert_eq!(answered[0].id, LISTED_ANSWERED + 2, "the last first");
    }

    #[test]
    fn bad_text_and_full_lists_are_refused() {
        let stores = stores();
        refused(stores.add_idea("a", "  ", "b", 0));
        // A long text is no bound. A fresh store keeps the list empty.
        let long = "t".repeat(100_000);
        self::stores().add_idea("b", &long, &long, 0).unwrap();
        refused(stores.propose_goal("c", "G", "w", Some(59), None, 0));
        refused(stores.propose_goal("d", "G", "w", None, Some(999), 0));
        for n in 0..MAX_OPEN_IDEAS {
            stores.add_idea(&format!("i{n}"), "I", "b", 0).unwrap();
        }
        refused(stores.add_idea("over", "I", "b", 0));
        assert!(stores.drop_idea(1).unwrap());
        assert!(!stores.drop_idea(1).unwrap());
        stores.add_idea("room", "I", "b", 0).unwrap();
        for n in 0..MAX_PROPOSED_GOALS {
            stores
                .propose_goal(&format!("p{n}"), "G", "w", None, None, 0)
                .unwrap();
        }
        refused(stores.propose_goal("over", "G", "w", None, None, 0));

        for n in 0..200 {
            stores.research_idea(&format!("n{n}"), 2, "x", n).unwrap();
        }
        let kept: i64 = stores
            .read(|db| {
                Ok(db.query_row(
                    "SELECT COUNT(*) FROM idea_notes WHERE idea = 2",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(kept, 200);
        let plans = stores.plans().unwrap();
        let idea = plans.ideas.iter().find(|idea| idea.id == 2).unwrap();
        assert_eq!(idea.notes.len(), usize::try_from(LISTED_NOTES).unwrap());
        assert_eq!(idea.notes.last().unwrap().at_ms, 199);
    }

    /// Each write of one op, taken back newest first, leaves the plans as
    /// they were (ADR `a-plan-write-takes-back-itself`).
    #[test]
    fn an_undo_of_each_write_leaves_the_plans_as_they_were() {
        let stores = stores();
        let old = stores.add_idea("i", "Old", "b", 0).unwrap();
        let goal = stores
            .propose_goal("g", "Watch", "w", Some(60), None, 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        let before = stores.plans().unwrap();
        let new = stores.add_idea("a", "New", "b", 1).unwrap();
        stores.research_idea("b", new, "n", 2).unwrap();
        let from = stores
            .propose_goal("c", "Go", "w", None, Some(new), 3)
            .unwrap();
        stores.conclude_idea("d", old, "No.", 4).unwrap();
        stores
            .goal_progress("e", goal, "Checked.", false, 5)
            .unwrap();
        stores.goal_progress("f", goal, "Done.", true, 6).unwrap();
        // The idea has a note and a goal, so it cannot go first.
        assert_eq!(stores.undo_idea("a", new).unwrap(), Step::Conflict);
        let undo = || {
            [
                stores.undo_goal_note("f", goal, 9).unwrap(),
                stores.undo_goal_note("e", goal, 9).unwrap(),
                stores.undo_idea_note("d", old).unwrap(),
                stores.undo_goal("c", from).unwrap(),
                stores.undo_idea_note("b", new).unwrap(),
                stores.undo_idea("a", new).unwrap(),
            ]
        };
        assert_eq!(undo(), [Step::Apply; 6]);
        assert_eq!(stores.plans().unwrap(), before);
        assert_eq!(undo(), [Step::AlreadyRestored; 6]);
        assert_eq!(stores.plans().unwrap(), before);
        // A late try of a filing call finds its row, and files nothing.
        assert_eq!(stores.add_idea("a", "New", "b", 9).unwrap(), new);
        assert_eq!(stores.plans().unwrap(), before);
    }

    /// A decision of the owner stays.
    #[test]
    fn an_undo_never_takes_back_what_the_owner_decided() {
        let stores = stores();
        let idea = stores.add_idea("a", "Idea", "b", 0).unwrap();
        let goal = stores
            .propose_goal("g", "Go", "w", None, Some(idea), 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        assert_eq!(stores.undo_goal("g", goal).unwrap(), Step::Conflict);
        assert_eq!(stores.undo_idea("a", idea).unwrap(), Step::Conflict);
        stores
            .goal_progress("n", goal, "Checked.", false, 1)
            .unwrap();
        stores.drop_goal(goal).unwrap();
        assert_eq!(stores.undo_goal_note("n", goal, 2).unwrap(), Step::Apply);
        assert_eq!(stores.plans().unwrap().goals, [], "it stays dropped");
        // The owner declined, or another call filed the item: nothing to do.
        let other = stores.propose_goal("h", "No", "w", None, None, 0).unwrap();
        assert_eq!(stores.undo_goal("g", other).unwrap(), Step::AlreadyRestored);
        assert_eq!(stores.plans().unwrap().goals.len(), 1);
        stores.decline_goal(other).unwrap();
        assert_eq!(stores.undo_goal("h", other).unwrap(), Step::AlreadyRestored);
    }

    /// The idea was reopened, and another call concluded it. The undo of
    /// the first conclusion removes its note alone.
    #[test]
    fn an_undo_reopens_only_what_its_own_note_ended() {
        let stores = stores();
        let idea = stores.add_idea("a", "Idea", "b", 0).unwrap();
        stores.conclude_idea("c1", idea, "No.", 1).unwrap();
        stores.reopen_idea(idea).unwrap();
        stores.conclude_idea("c2", idea, "Still no.", 2).unwrap();
        assert_eq!(stores.undo_idea_note("c1", idea).unwrap(), Step::Apply);
        let answered = &stores.plans().unwrap().answered[0];
        assert_eq!(answered.notes.len(), 1);
        assert_eq!(answered.notes[0].text, "Still no.");
        assert_eq!(stores.undo_idea_note("c2", idea).unwrap(), Step::Apply);
        assert_eq!(stores.plans().unwrap().ideas[0].notes, []);
    }

    /// A later note of another call moved the check, so the undo of an
    /// older note leaves the check where it is.
    #[test]
    fn an_undo_leaves_a_check_that_a_later_note_moved() {
        let stores = stores();
        let goal = stores
            .propose_goal("g", "Watch", "w", Some(60), None, 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        let next = || stores.plans().unwrap().goals[0].next_check_ms;
        stores
            .goal_progress("n1", goal, "One.", false, 1_000)
            .unwrap();
        stores
            .goal_progress("n2", goal, "Two.", false, 2_000)
            .unwrap();
        assert_eq!(stores.undo_goal_note("n1", goal, 9).unwrap(), Step::Apply);
        assert_eq!(next(), Some(62_000));
        assert_eq!(stores.undo_goal_note("n2", goal, 9).unwrap(), Step::Apply);
        assert_eq!(next(), Some(61_000));
    }

    /// No undo passes a bound of the plans.
    #[test]
    fn an_undo_with_no_room_leaves_the_item_ended() {
        let stores = stores();
        let idea = stores.add_idea("a", "Idea", "b", 0).unwrap();
        stores.conclude_idea("c", idea, "No.", 1).unwrap();
        for n in 0..MAX_OPEN_IDEAS {
            stores.add_idea(&format!("i{n}"), "More", "b", 2).unwrap();
        }
        assert_eq!(stores.undo_idea_note("c", idea).unwrap(), Step::Conflict);
        assert_eq!(stores.plans().unwrap().answered[0].notes.len(), 1);
        let active = |n: i64| {
            let id = stores
                .propose_goal(&format!("g{n}"), "Go", "w", None, None, 0)
                .unwrap();
            assert!(stores.accept_goal(id, 0).unwrap());
            id
        };
        let goal = active(-1);
        stores.goal_progress("d", goal, "Done.", true, 1).unwrap();
        for n in 0..MAX_ACTIVE_GOALS {
            active(n);
        }
        assert_eq!(stores.undo_goal_note("d", goal, 2).unwrap(), Step::Conflict);
    }

    /// A file from before schema 45 has no `before_ms`. A goal that comes
    /// back is planned from the time of the undo, so it is never lost.
    #[test]
    fn a_note_of_an_older_file_plans_the_check_from_now() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        let goal = stores
            .propose_goal("g", "Watch", "w", Some(60), None, 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        stores.goal_progress("d", goal, "Done.", true, 1).unwrap();
        drop(stores);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE goal_notes DROP COLUMN before_ms; PRAGMA user_version = 43",
        )
        .unwrap();
        drop(conn);
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(
            stores.undo_goal_note("d", goal, 5_000).unwrap(),
            Step::Apply
        );
        assert_eq!(stores.plans().unwrap().goals[0].next_check_ms, Some(65_000));
    }
}
