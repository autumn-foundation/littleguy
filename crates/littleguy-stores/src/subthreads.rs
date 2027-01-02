//! The side threads of the assistant (ADR `a-littleguy-has-side-threads`).
//!
//! A row names one side thread: its title, who opened it and where it
//! stands. Its turns are not here. They are in the runtime file of the
//! thread, in the folder that [`Subthread::folder`] names.
//!
//! Each change of the phase goes through the kernel
//! [`littleguy_core::subthread::step`] in one transaction, so two changes
//! at once never leave a phase that the kernel refuses.
//!
//! [`SqliteStores::for_subthread`] gives the same stores to a side thread.
//! It sees only its own approvals there. The memory, the wakes and every
//! other table stay shared.

use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::early_stop::EarlyStop;
use littleguy_core::subthread::{Event, Phase, step};
use littleguy_core::thread_model::ThreadModel;
use littleguy_core::{SubthreadId, ThreadMessageId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::SqliteStores;
use super::subthread_asks::fail;

/// Who opened a side thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opener {
    /// The owner.
    Owner,
    /// The main chat of the assistant.
    Assistant,
}

impl Opener {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Assistant => "assistant",
        }
    }

    /// A text that no version wrote reads as the assistant, which holds
    /// fewer rights.
    fn parse(text: &str) -> Self {
        if text == "owner" {
            Self::Owner
        } else {
            Self::Assistant
        }
    }
}

pub(crate) const fn phase_text(phase: Phase) -> &'static str {
    match phase {
        Phase::Idle => "idle",
        Phase::Working => "working",
        Phase::Waiting => "waiting",
        Phase::Archived => "archived",
    }
}

/// The phase of a stored text. A text that no version wrote reads as
/// working, so the next start of the daemon settles the thread.
fn phase_of(text: &str) -> Phase {
    match text {
        "idle" => Phase::Idle,
        "waiting" => Phase::Waiting,
        "archived" => Phase::Archived,
        _ => Phase::Working,
    }
}

/// One side thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subthread {
    /// Its number.
    pub id: SubthreadId,
    /// Its name. A thread with no name yet takes it from its first message.
    pub title: Option<String>,
    /// Who opened it.
    pub opener: Opener,
    /// Where it stands.
    pub phase: Phase,
    /// Whether the last completed turn failed.
    pub last_turn_failed: bool,
    /// Why the last completed turn gave no whole answer, when it did not
    /// fail (ADR `a-side-thread-goes-on-after-an-early-stop`).
    pub early_stop: Option<EarlyStop>,
    /// How many messages wait for their turn.
    pub queued: u32,
    /// How many messages got no answer, and wait for the owner.
    pub unanswered: u32,
    /// The project where it has a project Sprite of its own (ADR
    /// `a-thread-with-its-own-sprite`).
    pub project: Option<String>,
    /// The model that it asked for. `None` is the one of the main chat (ADR
    /// `a-thread-picks-its-model`).
    pub model: Option<ThreadModel>,
    /// When it was opened, in epoch milliseconds.
    pub created_ms: i64,
    /// When it last changed, in epoch milliseconds.
    pub active_ms: i64,
}

impl Subthread {
    /// The name of the folder and of the replica of the thread.
    ///
    /// It holds the open time beside the number. The numbers start again
    /// in a new memory file, and a new thread must never open the files of
    /// an old one.
    #[must_use]
    pub fn folder(&self) -> String {
        format!("{}-{}", self.id.get(), self.created_ms)
    }
}

pub(crate) const COLUMNS: &str = "id, title, opener, phase, created_ms, active_ms, project, model, last_turn_failed, \
     (SELECT COUNT(*) FROM subthread_asks a WHERE a.thread = subthreads.id AND a.state = 'waits'), \
     (SELECT COUNT(*) FROM subthread_asks a WHERE a.thread = subthreads.id AND a.state = 'failed'), \
     early_stop, goes_on";

pub(crate) fn subthread(row: &Row<'_>) -> rusqlite::Result<Subthread> {
    let id: u32 = row.get(0)?;
    let opener: String = row.get(2)?;
    let phase: String = row.get(3)?;
    // A text that this build cannot read is an error. The model of the main
    // chat in its place would be a silent change.
    let model = row
        .get::<_, Option<String>>(7)?
        .map(|text| serde_json::from_str(&text))
        .transpose()
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                7,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
    Ok(Subthread {
        id: SubthreadId::new(id).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Integer,
                Box::new(error),
            )
        })?,
        title: row.get(1)?,
        opener: Opener::parse(&opener),
        phase: phase_of(&phase),
        last_turn_failed: row.get(8)?,
        early_stop: match row.get(11)? {
            Some(reason) => Some(EarlyStop {
                reason,
                goes_on: row.get(12)?,
            }),
            None => None,
        },
        queued: row.get(9)?,
        unanswered: row.get(10)?,
        created_ms: row.get(4)?,
        active_ms: row.get(5)?,
        project: row.get(6)?,
        model,
    })
}

pub(crate) fn find(conn: &Connection, id: SubthreadId) -> rusqlite::Result<Option<Subthread>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM subthreads WHERE id = ?1"),
        params![id.get()],
        subthread,
    )
    .optional()
}

/// What a move of a thread did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moved {
    /// The thread, after the move.
    Done(Subthread),
    /// The thread as it stands: its phase or a queued message prevents the move.
    Refused(Subthread),
    /// No thread has the number.
    Unknown,
}

/// How a turn of a thread ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEnd<'a> {
    /// It gave its answer.
    Answered,
    /// It failed, for this reason.
    Failed(&'a str),
    /// It stopped before its whole answer.
    Early(EarlyStop),
}

impl SqliteStores {
    /// The stores for the side thread `id`: the same file, where the
    /// approvals are those of the thread only.
    #[must_use]
    pub fn for_subthread(&self, id: SubthreadId) -> Self {
        let template = self
            .template
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Self {
            source: Arc::clone(&self.source),
            #[cfg(feature = "aletheia")]
            mirror_scopes: Arc::clone(&self.mirror_scopes),
            seat: Some(id),
            template: Mutex::new(template),
            news: Mutex::new(None),
            kept: Mutex::new(None),
        }
    }

    /// Opens a side thread for the request `key`, and returns it. A second
    /// request with the same key gets the first thread. With `project`, the
    /// thread has a project Sprite of its own there. With `model`, it runs on
    /// that one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn open_subthread(
        &self,
        key: &str,
        title: Option<&str>,
        opener: Opener,
        (project, model): (Option<&str>, Option<&ThreadModel>),
        now_ms: i64,
    ) -> Result<Subthread, AgentError> {
        let model = model
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| AgentError::new(ErrorKind::Decode, error.to_string()))?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO subthreads (key, title, opener, phase, created_ms, active_ms, project, model) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7) ON CONFLICT (key) DO NOTHING",
                params![
                    key,
                    title,
                    opener.as_str(),
                    phase_text(Phase::Idle),
                    now_ms,
                    project,
                    model
                ],
            )?;
            Ok(tx.query_row(
                &format!("SELECT {COLUMNS} FROM subthreads WHERE key = ?1"),
                params![key],
                subthread,
            )?)
        })
    }

    /// Each side thread, the newest change first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn subthreads(&self) -> Result<Vec<Subthread>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM subthreads ORDER BY active_ms DESC, id DESC"
            ))?;
            let rows = statement.query_map([], subthread)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The side thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn subthread(&self, id: SubthreadId) -> Result<Option<Subthread>, AgentError> {
        self.read(|conn| Ok(find(conn, id)?))
    }

    /// Names the side thread `id`. With `first` it only names a thread that
    /// has no name yet, so a message never replaces the name that the owner
    /// chose. Returns the thread, or `None` when no thread has the number.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn name_subthread(
        &self,
        id: SubthreadId,
        title: &str,
        first: bool,
    ) -> Result<Option<Subthread>, AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthreads SET title = ?1 WHERE id = ?2 AND (NOT ?3 OR title IS NULL)",
                params![title, id.get(), first],
            )?;
            Ok(find(tx, id)?)
        })
    }

    /// Moves the side thread `id` with `event`, when its phase allows it.
    /// Archive also requires an empty queue.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn move_subthread(
        &self,
        id: SubthreadId,
        event: Event,
        now_ms: i64,
    ) -> Result<Moved, AgentError> {
        self.move_with_result(id, event, now_ms, None)
    }

    /// Ends a turn and records its outcome in the same transaction as its
    /// phase. The message of a turn that failed stays for the owner (ADR
    /// `a-side-thread-keeps-an-unanswered-message`). An early stop stays until
    /// the next turn ends (ADR `a-side-thread-goes-on-after-an-early-stop`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn end_subthread(
        &self,
        id: SubthreadId,
        now_ms: i64,
        end: &TurnEnd<'_>,
    ) -> Result<Moved, AgentError> {
        self.move_with_result(id, Event::End, now_ms, Some(end))
    }

    fn move_with_result(
        &self,
        id: SubthreadId,
        event: Event,
        now_ms: i64,
        outcome: Option<&TurnEnd<'_>>,
    ) -> Result<Moved, AgentError> {
        self.write(|tx| {
            let Some(mut thread) = find(tx, id)? else {
                return Ok(Moved::Unknown);
            };
            let Some(phase) = step(thread.phase, event) else {
                return Ok(Moved::Refused(thread));
            };
            // A message can arrive before the worker leaves Idle. Check in
            // the same transaction so it cannot slip past the archive.
            if event == Event::Archive
                && tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM subthread_asks \
                     WHERE thread = ?1 AND state = 'waits')",
                    [id.get()],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Ok(Moved::Refused(thread));
            }
            if let Some(end) = outcome {
                thread.last_turn_failed = matches!(end, TurnEnd::Failed(_));
                thread.early_stop = match end {
                    TurnEnd::Early(stop) => Some(stop.clone()),
                    TurnEnd::Answered | TurnEnd::Failed(_) => None,
                };
            }
            if let Some(TurnEnd::Failed(why)) = outcome {
                let of_turn: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM subthread_asks \
                         WHERE key = (SELECT turn_key FROM subthreads WHERE id = ?1)",
                        [id.get()],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(ask) = of_turn
                    && fail(tx, ThreadMessageId::new(ask), why)?
                {
                    thread.unanswered = thread.unanswered.saturating_add(1);
                }
            }
            tx.execute(
                "UPDATE subthreads SET phase = ?1, active_ms = ?2, last_turn_failed = ?4, \
                 early_stop = ?5, goes_on = ?6 WHERE id = ?3",
                params![
                    phase_text(phase),
                    now_ms,
                    id.get(),
                    thread.last_turn_failed,
                    thread.early_stop.as_ref().map(|stop| &stop.reason),
                    thread.early_stop.as_ref().is_some_and(|stop| stop.goes_on),
                ],
            )?;
            thread.phase = phase;
            thread.active_ms = now_ms;
            Ok(Moved::Done(thread))
        })
    }

    /// The side thread that asked for the approval `id`, or `None` when the
    /// main chat asked or no record has the number.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn subthread_of_approval(&self, id: i64) -> Result<Option<SubthreadId>, AgentError> {
        self.read(|conn| {
            let found: Option<u32> = conn
                .query_row(
                    "SELECT subthread FROM approvals WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            Ok(found.and_then(|number| SubthreadId::new(number).ok()))
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Notice, Verdict};

    fn stores() -> SqliteStores {
        SqliteStores::open_in_memory().unwrap()
    }

    fn open(stores: &SqliteStores, key: &str) -> Subthread {
        stores
            .open_subthread(key, None, Opener::Owner, (None, None), 1_000)
            .unwrap()
    }

    fn notice(arguments: &serde_json::Value) -> Notice<'_> {
        Notice {
            key: "run:1",
            execution: "e1",
            signal: "tool_approval:1:0:c",
            tool: "write_file",
            arguments,
            truncated: false,
            reason: "ask",
        }
    }

    #[test]
    fn a_thread_keeps_the_model_that_it_asked_for() {
        let stores = stores();
        assert_eq!(open(&stores, "k1").model, None);
        let model = ThreadModel {
            provider: Some(littleguy_core::ModelProvider::OpenRouter),
            name: Some(String::from("a/b")),
            reasoning: Some(littleguy_core::ModelReasoning::High),
        };
        let thread = stores
            .open_subthread("k2", None, Opener::Owner, (None, Some(&model)), 1_000)
            .unwrap();
        assert_eq!(thread.model.as_ref(), Some(&model));
        assert_eq!(stores.subthread(thread.id).unwrap(), Some(thread));
    }

    #[test]
    fn a_retried_open_gets_the_first_thread() {
        let stores = stores();
        let one = open(&stores, "k1");
        assert_eq!(one.phase, Phase::Idle);
        assert_eq!(one.opener, Opener::Owner);
        assert_eq!(one.title, None);
        assert_eq!(
            stores
                .open_subthread(
                    "k1",
                    Some("other"),
                    Opener::Assistant,
                    (Some("app"), None),
                    2_000
                )
                .unwrap(),
            one
        );
        let two = open(&stores, "k2");
        assert_ne!(one.id, two.id);
        assert_ne!(one.folder(), two.folder());
        assert_eq!(stores.subthreads().unwrap().len(), 2);
    }

    #[test]
    fn a_thread_keeps_the_project_of_its_own_sprite() {
        let stores = stores();
        let own = stores
            .open_subthread("k1", None, Opener::Owner, (Some("app"), None), 1_000)
            .unwrap();
        assert_eq!(own.project.as_deref(), Some("app"));
        assert_eq!(stores.subthread(own.id).unwrap(), Some(own));
        assert_eq!(open(&stores, "k2").project, None);
    }

    #[test]
    fn the_first_message_names_a_thread_and_the_owner_renames_it() {
        let stores = stores();
        let id = open(&stores, "k1").id;
        let named = stores.name_subthread(id, "Fix the build", true).unwrap();
        assert_eq!(named.unwrap().title.as_deref(), Some("Fix the build"));
        let kept = stores.name_subthread(id, "Another message", true).unwrap();
        assert_eq!(kept.unwrap().title.as_deref(), Some("Fix the build"));
        let renamed = stores.name_subthread(id, "Build", false).unwrap();
        assert_eq!(renamed.unwrap().title.as_deref(), Some("Build"));
        let unknown = SubthreadId::new(99).unwrap();
        assert_eq!(stores.name_subthread(unknown, "x", false).unwrap(), None);
    }

    #[test]
    fn an_old_thread_gains_a_durable_turn_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let id = open(&SqliteStores::open(&path).unwrap(), "old").id;
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "ALTER TABLE subthreads DROP COLUMN last_turn_failed; ALTER TABLE subthreads DROP COLUMN segments_before; ALTER TABLE subthreads DROP COLUMN turn_key; ALTER TABLE subthreads DROP COLUMN early_stop; ALTER TABLE subthreads DROP COLUMN goes_on; ALTER TABLE subthread_asks DROP COLUMN error; PRAGMA user_version = 57;",
            )
            .unwrap();
        let stores = SqliteStores::open(&path).unwrap();
        assert!(!stores.subthreads().unwrap()[0].last_turn_failed);
        assert_eq!(stores.subthreads().unwrap()[0].early_stop, None);
        assert_eq!(stores.turn_of(id).unwrap().unwrap().segments_before, None);
        stores.move_subthread(id, Event::Start, 2_000).unwrap();
        stores
            .end_subthread(id, 3_000, &TurnEnd::Failed("no model"))
            .unwrap();
        drop(stores);
        let stores = SqliteStores::open(&path).unwrap();
        let thread = stores.subthread(id).unwrap().unwrap();
        assert_eq!(thread.phase, Phase::Idle);
        assert!(thread.last_turn_failed);
    }

    #[test]
    fn a_thread_moves_as_the_kernel_allows() {
        let stores = stores();
        let id = open(&stores, "k1").id;
        let moved = |event| stores.move_subthread(id, event, 5_000).unwrap();
        assert!(matches!(moved(Event::Start), Moved::Done(t) if t.phase == Phase::Working));
        assert!(matches!(moved(Event::Archive), Moved::Refused(t) if t.phase == Phase::Working));
        assert!(matches!(moved(Event::Ask), Moved::Done(t) if t.phase == Phase::Waiting));
        assert!(matches!(moved(Event::Start), Moved::Done(_)));
        assert!(matches!(moved(Event::End), Moved::Done(t) if t.active_ms == 5_000));
        assert!(matches!(moved(Event::Archive), Moved::Done(_)));
        assert!(matches!(moved(Event::Start), Moved::Refused(t) if t.phase == Phase::Archived));
        assert!(matches!(moved(Event::Restore), Moved::Done(t) if t.phase == Phase::Idle));
        let unknown = SubthreadId::new(99).unwrap();
        assert_eq!(
            stores.move_subthread(unknown, Event::Start, 1).unwrap(),
            Moved::Unknown
        );
    }

    #[test]
    fn two_threads_wait_on_one_signal_and_see_only_their_own_request() {
        let main = stores();
        let id = open(&main, "k1").id;
        let side = main.for_subthread(id);
        let args = json!({"path": "a.md"});
        let of_main = main.record_notice(&notice(&args)).unwrap();
        let of_side = side.record_notice(&notice(&args)).unwrap();
        assert_ne!(of_main, of_side);

        let open_main = main.open_approvals().unwrap();
        let open_side = side.open_approvals().unwrap();
        assert_eq!(
            open_main.iter().map(|r| r.id).collect::<Vec<_>>(),
            [of_main]
        );
        assert_eq!(
            open_side.iter().map(|r| r.id).collect::<Vec<_>>(),
            [of_side]
        );
        // The runtime of the thread knows the signal by its engine name.
        assert_eq!(open_side[0].signal.as_deref(), Some("tool_approval:1:0:c"));

        assert_eq!(main.approval(of_side).unwrap(), None);
        assert_eq!(side.approval(of_main).unwrap(), None);
        assert!(!main.set_verdict(of_side, Verdict::Approved).unwrap());
        assert!(side.set_verdict(of_side, Verdict::Approved).unwrap());

        let claimed = side
            .claim_wait("tool_approval:1:0:c", "e1", Some("cli"))
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, of_side);
        assert_eq!(claimed.signal.as_deref(), Some("tool_approval:1:0:c"));

        assert_eq!(main.subthread_of_approval(of_side).unwrap(), Some(id));
        assert_eq!(main.subthread_of_approval(of_main).unwrap(), None);
        assert_eq!(main.subthread_of_approval(999).unwrap(), None);
        // The badge of the owner counts each request.
        assert_eq!(
            main.waiting(crate::waiting::CouncilKinds::default())
                .unwrap()
                .approvals,
            1
        );
    }

    #[test]
    fn a_side_thread_shares_the_memory_file() {
        let main = stores();
        let id = open(&main, "k1").id;
        let side = main.for_subthread(id);
        assert_eq!(side.subthreads().unwrap(), main.subthreads().unwrap());
    }
}
