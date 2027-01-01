//! The reads that answer beside the loop of the daemon.
//!
//! The loop handles one job at a time, and a chat holds it until its run
//! ends. A page that only reads then waited for the whole run. Everything
//! that a read needs is durable, so it does not need the loop.
//!
//! So the daemon publishes a [`View`] after each job: shared handles on
//! the stores, the config, and the parts that live in memory, such as the
//! pairs. A [`Reads`] keeps the newest view. The web and the socket ask it
//! first, and a read never waits for a run. A write and a chat still go
//! through the loop.
//!
//! The state of the assistant comes from the runtime database. A reader
//! opens it read only, as the run log tools do, and takes the newest state
//! snapshot that the engine committed. While an op runs, that is the state
//! before the op, as the runtime query gives it.

use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};

use anyhow::{Context, Result};
use autumn_harvest_agent::{AgentId, AgentState, WorkspaceMount};
use littleguy_core::Config;
#[cfg(feature = "self-debug")]
use littleguy_core::thread_spend::model_name;
use littleguy_stores::SqliteStores;
use littleguy_stores::runtime_reads::{RuntimeFile as _, RuntimeReads};
use littleguy_stores::runtime_state::{EntityState, StateReader};

use super::conversation::{Conversation, spine_of};
#[cfg(feature = "self-debug")]
use crate::protocol::ModelSpend;
use crate::protocol::{Request, Response, WorkspaceEntry};

/// Everything that a read needs, as the daemon had it after its last job.
#[derive(Clone)]
pub struct View {
    pub(super) owner_uid: u32,
    /// The next wake of the runtime when the view was published.
    pub(super) next_wake_ms: Option<i64>,
    /// The kind of that wake, when the armed wake is due then.
    pub(super) next_wake_kind: Option<&'static str>,
    /// The next try of a kept answer (ADR `a-lost-answer-goes-out-again`).
    pub(super) next_answer_ms: Option<i64>,
    /// The time of the armed heartbeat, when the engine timer aims at one
    /// (ADR `the-owner-looks-ahead`).
    #[cfg(feature = "ahead")]
    pub(super) armed_beat_ms: Option<i64>,
    /// The council kinds that the waiting counts name.
    pub(super) waiting_kinds: littleguy_stores::waiting::CouncilKinds,
    pub(super) config: Arc<Config>,
    pub(super) stores: Option<Arc<SqliteStores>>,
    pub(super) approvals: Option<Arc<SqliteStores>>,
    /// The database path of the owner, for the workspace beside it.
    pub(super) db: PathBuf,
    /// The codecs of the workspace snapshots.
    pub(super) workspace_codecs: autumn_harvest::payload_codec::PayloadCodecs,
    /// The runtime database, for the state of the assistant and its past
    /// conversations.
    /// The daemon keeps its connection and closes it.
    pub(super) runtime: Arc<RuntimeReads>,
    /// The reader of the state of the assistant, which the daemon keeps.
    pub(super) state_reader: Arc<StateReader<Conversation>>,
    pub(super) assistant: AgentId,
    /// The op that runs now, and its stop.
    pub(super) live: Arc<super::live::Live>,
    /// The pairs, from the routing in memory.
    pub(super) pairs: Response,
    #[cfg(feature = "refine")]
    pub(super) refine: Option<Arc<crate::refine::Refine>>,
    /// The reflexes of the config and of the skills.
    #[cfg(feature = "reflexes")]
    pub(super) reflex_rules: Vec<littleguy_core::reflex_rules::Reflex>,
    #[cfg(feature = "skills")]
    pub(super) skills_dir: Option<PathBuf>,
    /// Why the last sync of the skills folder failed, or `None`.
    #[cfg(feature = "skills")]
    pub(super) skills_sync_failure: Option<String>,
    /// The vet model, for a dry run of the vet beside the loop.
    #[cfg(feature = "skills")]
    pub(super) vet: Arc<dyn autumn_harvest_agent::AgentModel>,
    #[cfg(feature = "oauth")]
    pub(super) connections: Option<crate::oauth::Lister>,
    #[cfg(feature = "patches")]
    pub(super) patches: Option<Arc<crate::patches::Patches>>,
    #[cfg(feature = "scripts")]
    pub(super) scripts: Option<Arc<crate::scripts::Scripts>>,
    #[cfg(feature = "aletheia")]
    pub(super) recaller: Option<crate::recall::Recaller>,
    /// The AletheiaDB store, for the memory health (ADR `memory-health`).
    #[cfg(feature = "aletheia")]
    pub(super) memory: Option<Arc<littleguy_stores::aletheia::AletheiaStores>>,
    /// Why the AletheiaDB store did not open at start.
    #[cfg(feature = "aletheia")]
    pub(super) memory_down: Option<String>,
    /// The build sweep (ADR `old-builds-leave-the-disk`).
    #[cfg(feature = "disk")]
    pub(super) disk: Option<Arc<crate::disk::sweep::Disk>>,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View")
            .field("assistant", &self.assistant)
            .finish_non_exhaustive()
    }
}

/// The newest [`View`] of the daemon.
#[derive(Debug, Default)]
pub struct Reads {
    now: RwLock<Option<Arc<View>>>,
    /// The side threads, once `lg serve` hosts them (ADR
    /// `a-littleguy-has-side-threads`).
    #[cfg(feature = "subthreads")]
    threads: std::sync::OnceLock<Arc<super::subthreads::Threads>>,
}

impl Reads {
    /// Keeps `view` as the newest.
    pub(super) fn publish(&self, view: View) {
        *self.now.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(view));
    }

    /// The side threads, when this daemon hosts them.
    #[cfg(feature = "subthreads")]
    pub(super) fn threads(&self) -> Option<&Arc<super::subthreads::Threads>> {
        self.threads.get()
    }

    /// Hosts `threads`. A second call keeps the first ones.
    #[cfg(feature = "subthreads")]
    pub(super) fn host(
        &self,
        threads: Arc<super::subthreads::Threads>,
    ) -> Arc<super::subthreads::Threads> {
        Arc::clone(self.threads.get_or_init(|| threads))
    }

    /// The uid of the owner, from the newest view. `None` before the first
    /// view.
    #[cfg(any(feature = "acp", feature = "subthreads"))]
    pub fn owner_uid(&self) -> Option<u32> {
        self.now
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|view| view.owner_uid)
    }

    /// The status of a hook answer, from the newest view: the next wake as
    /// the loop last saw it, and the waiting counts read now. `None` before
    /// the first view.
    pub fn status(&self) -> Option<super::HookStatus> {
        let view = self
            .now
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        // A kept answer can need a tick before the runtime wake. That tick
        // has no kind.
        let next_wake_ms = super::earlier(view.next_wake_ms, view.next_answer_ms);
        #[cfg(feature = "subthreads")]
        let next_wake_ms = super::earlier(
            next_wake_ms,
            self.threads().and_then(|threads| threads.next_wake_ms()),
        );
        Some(super::HookStatus {
            next_wake_ms,
            next_wake_kind: view
                .next_wake_kind
                .filter(|_| next_wake_ms == view.next_wake_ms),
            waiting: view
                .stores
                .as_deref()
                .and_then(|stores| super::waiting_in(stores, view.waiting_kinds)),
        })
    }

    /// Why the memory is off although the config turns it on. `None` when it
    /// works, when the config turns it off, and before the first view.
    #[cfg(feature = "aletheia")]
    pub fn memory_down(&self) -> Option<String> {
        let now = self.now.read().unwrap_or_else(PoisonError::into_inner);
        now.as_ref()?.memory_down.clone()
    }

    /// A build without the store has no memory that fails to open.
    #[cfg(not(feature = "aletheia"))]
    pub const fn memory_down(&self) -> Option<String> {
        let _ = self;
        None
    }

    /// The answer to `request` from `uid`, when it is a read that needs no
    /// loop. `None` sends it through the loop.
    pub async fn answer(&self, uid: u32, request: &Request) -> Option<Response> {
        let view = self
            .now
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        // Only the owner reads. The loop refuses anyone else.
        if uid != view.owner_uid {
            return None;
        }
        // A request of a side thread never enters the loop of the main
        // chat, so both run at the same time.
        #[cfg(feature = "subthreads")]
        if let Some(threads) = self.threads()
            && let Some(answer) = threads.answer(&view, request).await
        {
            return Some(answer);
        }
        let answer = view.answer(request).await?;
        Some(answer.unwrap_or_else(|error| {
            tracing::error!(error = %format!("{error:#}"), "a read failed");
            Response::Error {
                message: format!("{error:#}"),
            }
        }))
    }
}

/// The answer to a read of the overlays in a build without them. A list is
/// off, and one overlay is an error.
#[cfg(not(feature = "refine"))]
fn no_refine(request: &Request) -> Response {
    let message = crate::features::missing("lg refine", "refine");
    match request {
        Request::Overlays => Response::Off { message },
        _ => Response::Error { message },
    }
}

impl View {
    /// The answer to a read of the memory store (ADR memory-health).
    #[cfg(feature = "aletheia")]
    async fn memory_answer(&self, request: &Request) -> Response {
        crate::memory_health::answer(
            self.memory.as_deref(),
            self.memory_down.as_deref(),
            self.stores.as_deref(),
            request,
        )
        .await
    }

    /// The answer to a read of the memory store, in a build without it.
    /// It answers at once, and the build with the store awaits.
    #[cfg(not(feature = "aletheia"))]
    fn memory_answer(&self, request: &Request) -> std::future::Ready<Response> {
        let _ = self;
        std::future::ready(crate::memory_health::answer(request))
    }

    /// The look-ahead list of the next `hours` (ADR `the-owner-looks-ahead`).
    #[cfg(feature = "ahead")]
    fn ahead(&self, hours: Option<u32>) -> Result<Response> {
        super::ahead::answer(
            &self.config,
            self.stores.as_deref(),
            super::ahead::Timers {
                engine_ms: self.next_wake_ms,
                beat_ms: self.armed_beat_ms,
            },
            hours,
            jiff::Timestamp::now().as_millisecond(),
        )
    }

    /// The look-ahead list is off in a build without it.
    #[cfg(not(feature = "ahead"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the list reads the view and its stores, which can fail"
    )]
    fn ahead(&self, _hours: Option<u32>) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("the look-ahead list", "ahead"),
        })
    }

    /// The look-back list of the last `hours` (ADR `the-owner-looks-back`).
    #[cfg(feature = "lately")]
    fn lately(&self, hours: Option<u32>) -> Result<Response> {
        super::lately::answer(
            self.stores.as_deref(),
            hours,
            jiff::Timestamp::now().as_millisecond(),
        )
    }

    /// The look-back list is off in a build without it.
    #[cfg(not(feature = "lately"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the list reads the tick log of the view, which can fail"
    )]
    fn lately(&self, _hours: Option<u32>) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("the look-back list", "lately"),
        })
    }

    /// The diary of the last `days` local days (ADR
    /// `the-owner-reads-the-diary`).
    #[cfg(feature = "diary")]
    async fn diary(&self, days: Option<u32>) -> Result<Response> {
        super::diary::answer(
            littleguy_stores::runlog::RunLog::over(Arc::clone(&self.runtime)),
            self.stores.as_deref(),
            &self.config.memory.timezone,
            days,
            jiff::Timestamp::now(),
        )
        .await
    }

    /// The diary is off in a build without it.
    #[cfg(not(feature = "diary"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with the diary reads the ledger and the stores of the view"
    )]
    fn diary(&self, _days: Option<u32>) -> std::future::Ready<Result<Response>> {
        std::future::ready(Ok(Response::Off {
            message: crate::features::missing("the diary", "diary"),
        }))
    }

    /// A request of the prompt coach (ADR `the-coach-checks-its-quotes`).
    /// It waits on the model. Beside the loop, it holds no chat back.
    #[cfg(feature = "coach")]
    async fn coach(&self, request: &Request) -> Result<Response> {
        // Only the repeats read the messages of the owner.
        let said = match request {
            Request::CoachRepeats { .. } => super::history::said(&self.runtime, &self.assistant)?,
            _ => Vec::new(),
        };
        super::coach::answer(self.refine.as_deref(), request, &said).await
    }

    /// The coach is off in a build without it.
    #[cfg(not(feature = "coach"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with the coach reads the model of the view"
    )]
    fn coach(&self, _request: &Request) -> std::future::Ready<Result<Response>> {
        std::future::ready(Ok(Response::Off {
            message: crate::features::missing("the prompt coach", "coach"),
        }))
    }

    /// The spend or the diary, the two reads of the cost ledger.
    async fn ledger(&self, request: &Request) -> Result<Response> {
        match request {
            Request::Diary { days } => self.diary(*days).await,
            Request::Spend { since_ms } => {
                let keep_days = self.config.runs.keep_days;
                spend(&self.runtime, self.stores.as_deref(), *since_ms, keep_days).await
            }
            _ => Ok(Response::Error {
                message: String::from("this read cannot be answered"),
            }),
        }
    }

    /// The turns of the owner that hold `words` (ADR
    /// `the-owner-finds-a-past-conversation`).
    #[cfg(feature = "history-find")]
    fn find_past(&self, words: &str) -> Result<Response> {
        super::history::find(&self.runtime, &self.assistant, words)
    }

    /// The find is off in a build without it.
    #[cfg(not(feature = "history-find"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the find reads the runtime database of the view, which can fail"
    )]
    fn find_past(&self, _words: &str) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("finding past conversations", "history-find"),
        })
    }

    /// When the owner wrote in the last `days` days (ADR
    /// `the-owner-sees-when-they-write`).
    #[cfg(feature = "rhythm")]
    fn rhythm(&self, days: Option<u32>) -> Result<Response> {
        super::rhythm::answer(
            &self.config,
            &self.runtime,
            &self.assistant,
            days,
            jiff::Timestamp::now(),
        )
    }

    /// The rhythm is off in a build without it.
    #[cfg(not(feature = "rhythm"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the rhythm reads the runtime database of the view, which can fail"
    )]
    fn rhythm(&self, _days: Option<u32>) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("the rhythm", "rhythm"),
        })
    }

    /// How long the brief waited for the owner in the last `days` days
    /// (ADR `the-brief-meets-the-owner`).
    #[cfg(feature = "brief-wait")]
    fn brief_wait(&self, days: Option<u32>) -> Result<Response> {
        super::brief_wait::answer(
            &self.config,
            &self.runtime,
            self.stores.as_deref(),
            &self.assistant,
            days,
            jiff::Timestamp::now(),
        )
    }

    /// The brief wait is off in a build without it.
    #[cfg(not(feature = "brief-wait"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the brief wait reads the runtime database of the view, which can fail"
    )]
    fn brief_wait(&self, _days: Option<u32>) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("the brief wait", "brief-wait"),
        })
    }

    /// Which kept skills the ops of the last `days` days loaded (ADR
    /// `the-owner-sees-which-skills-earn-their-place`).
    #[cfg(feature = "shelf")]
    fn shelf(&self, days: Option<u32>) -> Result<Response> {
        super::shelf::answer(
            &self.config,
            self.skills_dir.as_deref(),
            self.refine.is_some(),
            self.stores.as_deref(),
            days,
            jiff::Timestamp::now().as_millisecond(),
        )
    }

    /// The shelf is off in a build without it.
    #[cfg(not(feature = "shelf"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the shelf reads the skills folder and the stores of the view, which can fail"
    )]
    fn shelf(&self, _days: Option<u32>) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("the shelf", "shelf"),
        })
    }

    /// The reversibility counters of the assistant (ADR
    /// `write-reversibility-in-shadow`). `None` when the snapshot cannot
    /// give the state, so the loop reads it.
    #[cfg(feature = "reversibility")]
    fn reversibility(&self) -> Option<Result<Response>> {
        let state = self.state()?;
        Some(state.map(|state| {
            super::reversibility::answer(&self.config, state.as_deref().map(Conversation::state))
        }))
    }

    /// What the owner can do on `record` beside the decision (ADR
    /// `the-owner-undoes-a-step`).
    #[cfg(feature = "reversibility")]
    fn extras(
        &self,
        stores: &SqliteStores,
        record: &littleguy_stores::ApprovalRecord,
    ) -> crate::approvals::Extras {
        super::reversibility::extras(&self.config, stores, record, |exec| {
            let reader = autumn_harvest_sqlite::SqliteReader::open(self.runtime.path())?;
            Ok(reader.load_history(exec)?)
        })
    }

    /// A build without reversibility offers only the decision.
    #[cfg(not(feature = "reversibility"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with reversibility reads the history of the run"
    )]
    fn extras(
        &self,
        _stores: &SqliteStores,
        _record: &littleguy_stores::ApprovalRecord,
    ) -> crate::approvals::Extras {
        crate::approvals::Extras::default()
    }

    /// Reversibility is off in a build without it.
    #[cfg(not(feature = "reversibility"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with reversibility reads the state of the view, which the loop may have to read"
    )]
    fn reversibility(&self) -> Option<Result<Response>> {
        Some(Ok(Response::Off {
            message: crate::features::missing("reversibility", "reversibility"),
        }))
    }

    /// The pages that `web_fetch` read in the last `days` days (ADR
    /// `the-owner-sees-what-the-assistant-reads`).
    #[cfg(feature = "sources")]
    fn sources(&self, days: Option<u32>) -> Result<Response> {
        super::sources::answer(
            &self.config,
            self.stores.as_deref(),
            days,
            jiff::Timestamp::now().as_millisecond(),
        )
    }

    /// The sources are off in a build without them.
    #[cfg(not(feature = "sources"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with the sources reads the fetch log of the view, which can fail"
    )]
    fn sources(&self, _days: Option<u32>) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("the sources", "sources"),
        })
    }

    /// The reflexes of the config and of the skills.
    #[cfg(feature = "reflexes")]
    fn reflexes(&self) -> Result<Response> {
        super::reflex_list(&self.reflex_rules, self.stores.as_deref())
    }

    /// A build without reflexes has none.
    #[cfg(not(feature = "reflexes"))]
    fn reflexes(&self) -> Result<Response> {
        super::reflex_list(&self.config, self.stores.as_deref())
    }

    /// The reflexes that `request` names, on the past calls.
    #[cfg(feature = "reflexes")]
    async fn try_reflexes(&self, request: &Request) -> Result<Response> {
        let rules = match request {
            Request::TryReflex { name } => super::reflexes::named(&self.reflex_rules, name),
            #[cfg(feature = "skills")]
            Request::TryDraftReflexes { draft } => {
                super::reflexes::of_draft(self.stores.as_deref(), *draft)?
            }
            _ => Err(crate::features::missing("skills", "skills")),
        };
        let rules = match rules {
            Ok(rules) => rules,
            Err(message) => return Ok(Response::Error { message }),
        };
        let past = crate::reflexes::past::Past::new(&self.runtime, &self.assistant, &self.config);
        let tries = past.try_on(rules).await?;
        Ok(Response::ReflexTries { tries })
    }

    /// A build without reflexes has none to try.
    #[cfg(not(feature = "reflexes"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with reflexes reads the runtime database"
    )]
    fn try_reflexes(&self, _request: &Request) -> std::future::Ready<Result<Response>> {
        std::future::ready(Ok(Response::Off {
            message: crate::features::missing("the reflexes", "reflexes"),
        }))
    }

    /// The look-ahead list, the look-back list, the shelf, the
    /// reversibility counters, the reflexes or the sources, for a request of one of
    /// them. `None` for any other request, and for a state that the
    /// snapshot cannot give.
    fn looks(&self, request: &Request) -> Option<Result<Response>> {
        match request {
            Request::Ahead { hours } => Some(self.ahead(*hours)),
            Request::Lately { hours } => Some(self.lately(*hours)),
            Request::Shelf { days } => Some(self.shelf(*days)),
            Request::Reversibility => self.reversibility(),
            Request::Sources { days } => Some(self.sources(*days)),
            Request::Reflexes => Some(self.reflexes()),
            _ => None,
        }
    }

    /// The past conversations (ADR 0039): the list, one conversation, a
    /// find, the rhythm of the turns, or the wait of the brief. `None` for
    /// any other request.
    fn past(&self, request: &Request) -> Option<Result<Response>> {
        match request {
            #[cfg(feature = "history")]
            Request::Conversations => Some(super::history::listing(
                &self.config,
                &self.runtime,
                &self.assistant,
            )),
            #[cfg(feature = "history")]
            Request::Conversation { id } => Some(super::history::conversation(
                &self.runtime,
                &self.assistant,
                *id,
            )),
            #[cfg(not(feature = "history"))]
            Request::Conversations => Some(Ok(Response::Off {
                message: crate::features::missing("past conversations", "history"),
            })),
            #[cfg(not(feature = "history"))]
            Request::Conversation { .. } => Some(Ok(Response::Error {
                message: crate::features::missing("past conversations", "history"),
            })),
            #[cfg(feature = "acp-load")]
            Request::EditorThread { session } => Some(super::history::editor_thread(
                &self.runtime,
                &self.assistant,
                session,
            )),
            #[cfg(not(feature = "acp-load"))]
            Request::EditorThread { .. } => Some(Ok(Response::Error {
                message: crate::features::missing("reopening an editor thread", "acp-load"),
            })),
            Request::FindPast { words } => Some(self.find_past(words)),
            Request::Rhythm { days } => Some(self.rhythm(*days)),
            Request::BriefWait { days } => Some(self.brief_wait(*days)),
            _ => None,
        }
    }

    /// The goals and the ideas.
    #[cfg(feature = "plans")]
    fn plans(&self) -> Result<Response> {
        super::plans::listing_of(&self.config, self.stores.as_deref())
    }

    /// The goals and the ideas are off in a build without them.
    #[cfg(not(feature = "plans"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with plans reads the store of the view, which can fail"
    )]
    fn plans(&self) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("goals and ideas", "plans"),
        })
    }

    /// The answer to `request`, when it is a read. `None` for any other
    /// request, and for a state that the snapshot cannot give.
    pub(super) async fn answer(&self, request: &Request) -> Option<Result<Response>> {
        Some(match request {
            Request::History
            | Request::EditorReplay { .. }
            | Request::Unread
            | Request::MarkSeen { .. }
            | Request::Thread => {
                return self.talk(request);
            }
            Request::Workspace => {
                let state = self.state()?;
                match state {
                    Ok(state) => self.workspace_files(state).await,
                    Err(error) => Err(error),
                }
            }
            Request::WorkspaceFile { path } => {
                let state = self.state()?;
                match state {
                    Ok(state) => self.workspace_file(state, path.clone()).await,
                    Err(error) => Err(error),
                }
            }
            Request::Conversations
            | Request::Conversation { .. }
            | Request::EditorThread { .. }
            | Request::FindPast { .. }
            | Request::Rhythm { .. }
            | Request::BriefWait { .. } => {
                return self.past(request);
            }
            Request::Approvals => {
                super::gate::approval_list(self.approvals.as_deref(), |stores, record| {
                    self.extras(stores, record)
                })
            }
            Request::Notes => super::notes_listing(&self.config, self.stores.as_deref()),
            Request::MemoryLeft => super::memory_left(&self.config, self.stores.as_deref()),
            Request::MemoryHeld => super::held::listing(&self.config, self.stores.as_deref()),
            Request::MemoryEnded => super::conflicts::listing(&self.config, self.stores.as_deref()),
            Request::SqlProfile => Ok(super::sql_profile()),
            Request::Ahead { .. }
            | Request::Lately { .. }
            | Request::Shelf { .. }
            | Request::Reversibility
            | Request::Reflexes
            | Request::Sources { .. } => {
                return self.looks(request);
            }
            Request::TryReflex { .. } | Request::TryDraftReflexes { .. } => {
                self.try_reflexes(request).await
            }
            Request::Spend { .. } | Request::Diary { .. } => self.ledger(request).await,
            Request::Recall { .. } => Ok(self.recall(request).await),
            Request::MemoryHealth | Request::MemoryNodes { .. } | Request::MemoryNode { .. } => {
                Ok(self.memory_answer(request).await)
            }
            #[cfg(feature = "disk")]
            Request::Disk | Request::DiskSweep { .. } => {
                Ok(super::disk::answer(self.disk.as_ref(), request))
            }
            #[cfg(not(feature = "disk"))]
            Request::Disk | Request::DiskSweep { .. } => Ok(super::disk::answer(request)),
            Request::Plans => self.plans(),
            Request::TabCounts => self.tab_counts(),
            Request::Skills => self.skills_listing(false),
            Request::SkillConsolidation => self.skills_listing(true),
            // A dry run waits on one model call per item. Beside the loop,
            // it holds no chat, approval or timer back.
            Request::VetKept { name } => self.vet_kept(name.as_deref()).await,
            Request::CoachQuotes { .. }
            | Request::CoachTidy { .. }
            | Request::CoachRepeats { .. } => self.coach(request).await,
            #[cfg(feature = "refine")]
            Request::Overlays | Request::OverlayShow { .. } => {
                super::refine::read(self.refine.as_deref(), request.clone()).await
            }
            #[cfg(feature = "oauth")]
            Request::Connections => crate::oauth::listing(self.connections.as_ref()).await,
            #[cfg(not(feature = "refine"))]
            Request::Overlays | Request::OverlayShow { .. } => Ok(no_refine(request)),
            #[cfg(not(feature = "oauth"))]
            Request::Connections => Ok(Response::Off {
                message: crate::features::missing("an OAuth connection", "oauth"),
            }),
            #[cfg(feature = "patches")]
            Request::Patches => super::patches::listing_of(self.patches.as_deref()),
            #[cfg(not(feature = "patches"))]
            Request::Patches => Ok(super::patches::off(request)),
            #[cfg(feature = "scripts")]
            Request::Scripts => super::scripts::listing_of(self.scripts.as_deref()),
            #[cfg(not(feature = "scripts"))]
            Request::Scripts => Ok(super::scripts::off(request)),
            Request::Pairs => Ok(self.pairs.clone()),
            // The op holds the loop while it runs, so neither one can go
            // through the loop.
            Request::Running => Ok(self.running()),
            Request::StopRun { run } => Ok(self.stop_run(run)),
            _ => return None,
        })
    }

    /// The op that runs now.
    fn running(&self) -> Response {
        Response::Running {
            op: self.live.running(),
        }
    }

    /// Stops the op of `run`, when it runs now.
    fn stop_run(&self, run: &littleguy_core::OpRunId) -> Response {
        Response::Stopped {
            stopped: self.live.stop_run(run),
        }
    }

    /// What waits on each tab of the workspace page: the counts of the
    /// listings of the tabs, with no listing read. A listing that is off
    /// counts nothing.
    fn tab_counts(&self) -> Result<Response> {
        // The tabs count each proposal, also one that the council may still
        // decide. So this names no council kind.
        let waiting = match self.stores.as_deref() {
            Some(stores) => stores.waiting(littleguy_stores::waiting::CouncilKinds::default())?,
            None => littleguy_stores::waiting::Waiting::default(),
        };
        let has_plans = cfg!(feature = "plans") && self.config.tools.plans;
        #[cfg(feature = "skills")]
        let has_skills = super::skills::listing_off_for(
            self.skills_dir.is_some(),
            self.refine.is_some(),
            &self.config.skills,
        )
        .is_none();
        #[cfg(not(feature = "skills"))]
        let has_skills = false;
        #[cfg(feature = "patches")]
        let has_patches = self.patches.is_some();
        #[cfg(not(feature = "patches"))]
        let has_patches = false;
        #[cfg(feature = "scripts")]
        let has_scripts = self.scripts.is_some();
        #[cfg(not(feature = "scripts"))]
        let has_scripts = false;
        Ok(Response::TabCounts {
            goals: if has_plans { waiting.goals } else { 0 },
            skills: if has_skills { waiting.skills } else { 0 },
            patches: has_patches.then_some(waiting.patches),
            scripts: has_scripts.then_some(waiting.scripts),
        })
    }

    /// The skills, the drafts and the evals of the skills, or the
    /// consolidation alone when `consolidation_only`.
    #[cfg(feature = "skills")]
    fn skills_listing(&self, consolidation_only: bool) -> Result<Response> {
        let listed = super::skills::listing_of(
            self.skills_dir.as_deref(),
            self.refine.is_some(),
            self.stores.as_deref(),
            &self.config.skills,
            consolidation_only,
        )?;
        #[cfg(feature = "scripts")]
        let scripts = Some(super::scripts::listing_of(self.scripts.as_deref())?);
        #[cfg(not(feature = "scripts"))]
        let scripts: Option<Response> = None;
        Ok(super::skills::with_sync_failure(
            super::skills::with_chains(listed, scripts.as_ref()),
            super::skills::unloaded(self.refine.is_some(), self.skills_sync_failure.as_deref()),
        ))
    }

    /// The conversation that goes on: its turns, the unread count, a seen
    /// mark and the chat thread (ADR 0052, ADR `news-outlives-the-window`).
    fn talk(&self, request: &Request) -> Option<Result<Response>> {
        Some(match request {
            Request::History => {
                let state = self.state()?;
                state.map(|state| Response::History {
                    turns: spine_of(state.as_ref()).turns.clone(),
                })
            }
            #[cfg(feature = "acp-load")]
            Request::EditorReplay { conversation } => {
                // Read the kept ops before the state. Then the window is at
                // least as new as each op.
                let kept = super::replay::kept(&self.runtime, &self.assistant, *conversation);
                let state = self.state()?;
                state.and_then(|state| {
                    let window = spine_of(state.as_ref()).turns.clone();
                    Ok(super::replay::answer(kept?, window))
                })
            }
            // The seen mark is page bookkeeping in one row that no run
            // owns, so the write needs no loop. Before the stores open, the
            // loop opens them.
            Request::Unread => {
                let stores = self.stores.as_deref()?;
                // Read the kept news before the thread. Then the thread is
                // at least as new as the anchor of each row.
                let kept = stores.kept_news();
                let state = self.state()?;
                state.and_then(|state| super::unread_of(&spine_of(state.as_ref()), stores, &kept?))
            }
            Request::MarkSeen { mark, shown } => {
                let stores = self.stores.as_deref()?;
                let state = self.state()?;
                state.and_then(|state| {
                    super::mark_seen(&spine_of(state.as_ref()), stores, mark, *shown)
                })
            }
            Request::Thread => {
                // Read the kept news before the thread. Then the thread is
                // at least as new as the anchor of each row.
                let kept = self.stores.as_deref()?.kept_news();
                let state = self.state()?;
                state.and_then(|state| Ok(super::thread_of(&spine_of(state.as_ref()), &kept?)))
            }
            _ => return None,
        })
    }

    /// A dry run of the vet over the kept library (ADR
    /// `a-skill-is-vetted-for-its-use`). Its rows are bookkeeping that no
    /// run owns, so the write needs no loop.
    #[cfg(feature = "skills")]
    async fn vet_kept(&self, name: Option<&str>) -> Result<Response> {
        let has_refine = self.refine.is_some();
        if let Some(message) = super::skills::off_for(self.skills_dir.is_some(), has_refine) {
            return Ok(Response::Error { message });
        }
        let Some(dir) = self.skills_dir.as_deref() else {
            return Ok(Response::Error {
                message: String::from("skills need a folder"),
            });
        };
        let library = super::skills::KeptLibrary {
            dir,
            stores: self.stores.clone(),
            #[cfg(feature = "scripts")]
            scripts: self.scripts.as_deref(),
            model: Arc::clone(&self.vet),
        };
        let run = super::skills::gather_kept(&library, name)?;
        super::skills::vet_dry_run(run).await
    }

    /// A build without skills vets nothing.
    #[cfg(not(feature = "skills"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with skills reads the skills folder of the view"
    )]
    fn vet_kept(&self, _name: Option<&str>) -> std::future::Ready<Result<Response>> {
        std::future::ready(Ok(Response::Off {
            message: crate::features::missing("skills", "skills"),
        }))
    }

    /// A build without skills has none to list.
    #[cfg(not(feature = "skills"))]
    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the build with skills reads the store, which can fail"
    )]
    fn skills_listing(&self, _consolidation_only: bool) -> Result<Response> {
        Ok(Response::Off {
            message: crate::features::missing("skills", "skills"),
        })
    }

    /// The answer to the owner's `recall` (ADR 0061).
    #[cfg(feature = "aletheia")]
    async fn recall(&self, request: &Request) -> Response {
        let Request::Recall {
            query,
            what,
            limit,
            as_of,
        } = request
        else {
            return Response::Error {
                message: String::from("not a recall"),
            };
        };
        let ask = crate::recall::Ask {
            query,
            what: what.as_deref(),
            limit: *limit,
            as_of: as_of.as_deref(),
        };
        // A store that did not open is not off: the config asks for it.
        if let Some(why) = &self.memory_down {
            return crate::memory_health::down_answer(why);
        }
        crate::recall::answer(self.recaller.as_ref(), &ask).await
    }

    /// The answer to a `recall` in a build without the memory store.
    #[cfg(not(feature = "aletheia"))]
    #[expect(
        clippy::unused_self,
        reason = "the same call as the build with aletheia"
    )]
    fn recall(&self, _: &Request) -> std::future::Ready<Response> {
        std::future::ready(Response::Off {
            message: crate::features::missing("a recall of the memory", "aletheia"),
        })
    }

    /// The committed state of the assistant, or `None` with no run. The
    /// outer `None` means that the snapshot cannot give it, so the loop
    /// reads it.
    pub(super) fn state(&self) -> Option<Result<Option<Arc<Conversation>>>> {
        match committed_state(&self.state_reader, self.runtime.path(), &self.assistant) {
            Ok(Committed::NoRun) => Some(Ok(None)),
            Ok(Committed::State(state)) => Some(Ok(Some(state))),
            Ok(Committed::Unknown) => None,
            Err(error) => Some(Err(error)),
        }
    }

    /// The workspace of the assistant at `state`.
    pub(super) async fn workspace(
        &self,
        state: Option<Arc<Conversation>>,
    ) -> Result<autumn_harvest_agent::Workspace> {
        let store = crate::workspace_blobs::reader(
            crate::tools::workspace_for(&self.db),
            self.workspace_codecs.clone(),
        );
        let scope = WorkspaceMount::agent_scope(self.assistant.as_str());
        let head = state.and_then(|state| state.workspace.clone());
        crate::workspace_blobs::page(&store, &scope, head).await
    }

    async fn workspace_files(&self, state: Option<Arc<Conversation>>) -> Result<Response> {
        let files = self
            .workspace(state)
            .await?
            .files()
            .iter()
            .map(|(path, file)| WorkspaceEntry {
                path: path.clone(),
                bytes: u64::try_from(file.data.len()).unwrap_or(u64::MAX),
            })
            .collect();
        Ok(Response::Workspace { files })
    }

    async fn workspace_file(
        &self,
        state: Option<Arc<Conversation>>,
        path: String,
    ) -> Result<Response> {
        let workspace = self.workspace(state).await?;
        let Some(file) = workspace.get(&path) else {
            return Ok(Response::Error {
                message: format!("the workspace has no file {path}"),
            });
        };
        Ok(Response::WorkspaceFile {
            bytes: u64::try_from(file.data.len()).unwrap_or(u64::MAX),
            text: super::shown_text(&file.data),
            path,
        })
    }
}

/// What the runtime database holds as the state of the assistant.
///
/// `S` is the state: the decoded one by default, and the conversation that
/// the reader keeps in [`committed_state`].
#[derive(Debug)]
pub(super) enum Committed<S = Box<AgentState>> {
    /// The assistant has no run.
    NoRun,
    /// The newest committed state.
    State(S),
    /// The run has no snapshot that a reader can use, so the loop reads it.
    Unknown,
}

/// The newest committed state of agent `id` in the runtime database `db`.
/// The engine records a snapshot of the state at the start of each run
/// and after each op (`autumn_harvest::entity`), and the newest one is the
/// state that the runtime query gives.
///
/// The reader keeps the decoded state until the next snapshot, so two reads
/// with none between them share one [`Conversation`].
///
/// # Errors
///
/// Returns an error when the file cannot be read or a snapshot does not
/// decode.
pub(super) fn committed_state(
    reader: &StateReader<Conversation>,
    db: &std::path::Path,
    id: &AgentId,
) -> Result<Committed<Arc<Conversation>>> {
    if !db.exists() {
        return Ok(Committed::NoRun);
    }
    let read = reader.read_kept(
        db,
        autumn_harvest_agent::AGENT_WORKFLOW_NAME,
        id.as_str(),
        autumn_harvest::entity::ENTITY_STATE_SIDE_EFFECT,
        |text| {
            Ok::<_, anyhow::Error>(match decode_snapshot(text)? {
                Committed::State(state) => Some(Conversation::new(*state)),
                Committed::NoRun | Committed::Unknown => None,
            })
        },
    )?;
    match read {
        EntityState::NoRun => Ok(Committed::NoRun),
        EntityState::Unknown => Ok(Committed::Unknown),
        EntityState::Snapshot(kept) => Ok(Committed::State(kept)),
    }
}

/// A state snapshot whose `state` is an object, decoded in one pass. The
/// derive also takes an array, so [`decode_snapshot`] gives it only an
/// object.
#[derive(serde::Deserialize)]
struct Snapshot {
    #[serde(deserialize_with = "object")]
    state: Box<AgentState>,
}

/// An [`AgentState`] from a JSON object only. The derive also takes an
/// array, and the decode through a JSON value takes no array.
fn object<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Box<AgentState>, D::Error> {
    struct Object;
    impl<'de> serde::de::Visitor<'de> for Object {
        type Value = Box<AgentState>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a state object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            serde::Deserialize::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                .map(Box::new)
        }
    }
    from.deserialize_map(Object)
}

/// The committed state in the snapshot text `text`.
///
/// A snapshot that holds a state object decodes straight into the state.
/// Any other snapshot takes the decode through a JSON value, which says
/// why it fails, or that the snapshot holds no state. The two agree on
/// each snapshot that the first one takes.
fn decode_snapshot(text: &str) -> Result<Committed> {
    if text.trim_start().starts_with('{')
        && let Ok(Snapshot { state }) = serde_json::from_str::<Snapshot>(text)
    {
        return Ok(Committed::State(state));
    }
    let value: serde_json::Value =
        serde_json::from_str(text).context("a state snapshot is not JSON")?;
    let Some(state) = value.get("state").filter(|state| state.is_object()) else {
        return Ok(Committed::Unknown);
    };
    let state = serde_json::from_value(state.clone()).context("decoding a state snapshot")?;
    Ok(Committed::State(Box::new(state)))
}

/// The longest time that a spend request takes to arrive. The client sets
/// the start of the window before the daemon reads its own clock. Without
/// this margin, a window equal to `[runs] keep_days` always looks longer.
#[cfg(feature = "self-debug")]
const SPEND_LAG_MS: i64 = 60_000;

/// What the assistant spent since `since_ms`.
#[cfg(feature = "self-debug")]
async fn spend(
    runtime: &Arc<RuntimeReads>,
    stores: Option<&littleguy_stores::SqliteStores>,
    since_ms: i64,
    keep_days: u32,
) -> Result<Response> {
    let (mut models, partial) = ledger_spend(runtime, since_ms, keep_days).await?;
    models.extend(trial_spend(stores, since_ms)?);
    Ok(Response::Spend {
        since_ms,
        models,
        partial,
        threads: Vec::new(),
    })
}

/// The calls since `since_ms` in the cost ledger of `runtime`, one row for
/// each model, and whether older ones may be gone. The ledger read blocks,
/// so it runs on a blocking thread. The purge of `[runs] keep_days` takes
/// the calls of an old run, so an older window says that it is partial.
#[cfg(feature = "self-debug")]
pub(super) async fn ledger_spend(
    runtime: &Arc<RuntimeReads>,
    since_ms: i64,
    keep_days: u32,
) -> Result<(Vec<ModelSpend>, bool)> {
    let log = littleguy_stores::runlog::RunLog::over(Arc::clone(runtime));
    let (rows, first_ms) = tokio::task::spawn_blocking(move || {
        Ok::<_, autumn_harvest_agent::AgentError>((log.usage(since_ms)?, log.first_call_ms()?))
    })
    .await
    .context("the spend read stopped")?
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    let asked_ms = jiff::Timestamp::now()
        .as_millisecond()
        .saturating_sub(SPEND_LAG_MS);
    let partial = super::runs::lost(since_ms, asked_ms, keep_days, || {
        anyhow::Ok(first_ms.is_some_and(|first| first <= since_ms))
    })?;
    Ok((costly_first(by_model(rows.iter().map(ledger_row))), partial))
}

/// A row of the cost ledger as the protocol shows it, under the name of its
/// model.
#[cfg(feature = "self-debug")]
pub(super) fn ledger_row(row: &littleguy_stores::runlog::Usage) -> ModelSpend {
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    ModelSpend {
        model: model_name(&row.model).to_owned(),
        calls: count(row.calls),
        input_tokens: count(row.input_tokens),
        output_tokens: count(row.output_tokens),
        cost_usd_micros: count(row.cost_usd_micros),
        unpriced_calls: count(row.unpriced),
    }
}

/// `rows` with one row for each model, in the order of their first rows.
#[cfg(feature = "self-debug")]
pub(super) fn by_model(rows: impl IntoIterator<Item = ModelSpend>) -> Vec<ModelSpend> {
    let mut models: Vec<ModelSpend> = Vec::new();
    for row in rows {
        match models.iter_mut().find(|sum| sum.model == row.model) {
            Some(sum) => {
                sum.calls += row.calls;
                sum.input_tokens += row.input_tokens;
                sum.output_tokens += row.output_tokens;
                sum.cost_usd_micros += row.cost_usd_micros;
                sum.unpriced_calls += row.unpriced_calls;
            }
            None => models.push(row),
        }
    }
    models
}

/// `rows` with the most expensive one first.
#[cfg(feature = "self-debug")]
pub(super) fn costly_first(mut rows: Vec<ModelSpend>) -> Vec<ModelSpend> {
    rows.sort_by(|a, b| {
        (b.cost_usd_micros, b.calls)
            .cmp(&(a.cost_usd_micros, a.calls))
            .then_with(|| a.model.cmp(&b.model))
    });
    rows
}

/// The model calls since `since_ms` that the cost ledger does not hold,
/// one row per store and model, with the label of the store after the
/// model, such as ` (skill evals)`. The calls run on the model of this
/// agent, so their cost is its own (ADR `a-skill-proves-its-gain`).
#[cfg(feature = "self-debug")]
fn trial_spend(
    stores: Option<&littleguy_stores::SqliteStores>,
    since_ms: i64,
) -> Result<Vec<ModelSpend>> {
    let Some(stores) = stores else {
        return Ok(Vec::new());
    };
    let rows = stores.off_ledger_spend(littleguy_stores::off_ledger::ALL, since_ms)?;
    Ok(by_model(rows.into_iter().map(|(label, row)| ModelSpend {
        model: format!("{} ({label})", model_name(&row.model)),
        calls: row.calls,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        cost_usd_micros: row.cost_usd_micros,
        unpriced_calls: row.unpriced,
    })))
}

/// The spend answer of a build without the run log, which reads no ledger.
#[cfg(not(feature = "self-debug"))]
#[expect(
    clippy::unused_async,
    reason = "the run log build awaits a blocking read, and the caller awaits both"
)]
async fn spend(
    _runtime: &Arc<RuntimeReads>,
    _stores: Option<&littleguy_stores::SqliteStores>,
    _since_ms: i64,
    _keep_days: u32,
) -> Result<Response> {
    Ok(Response::Off {
        message: crate::features::missing("the spend read", "self-debug"),
    })
}

#[cfg(all(test, feature = "self-debug"))]
mod spend_tests {
    use super::*;

    /// Issue 812: one row for each model, whatever its effort.
    #[test]
    fn each_model_has_one_row_whatever_its_effort() {
        let row = |model: &str, cost, unpriced| littleguy_stores::runlog::Usage {
            model: model.to_owned(),
            calls: 1,
            input_tokens: 10,
            output_tokens: 2,
            cost_usd_micros: cost,
            unpriced,
            mean_latency_ms: 1,
            max_latency_ms: 1,
        };
        let rows = costly_first(by_model(
            [
                row("claude-opus-5-5+effort:high+fallbacks:default", 50, 0),
                row("claude-sonnet-5-5+effort:high", 40, 0),
                row("claude-sonnet-5-5+effort:low", 0, 1),
                row("claude-sonnet-5-5", 30, 0),
            ]
            .iter()
            .map(ledger_row),
        ));
        let brief: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    &*row.model,
                    row.calls,
                    row.cost_usd_micros,
                    row.unpriced_calls,
                )
            })
            .collect();
        assert_eq!(
            brief,
            [
                ("claude-sonnet-5-5", 3, 70, 1),
                ("claude-opus-5-5", 1, 50, 0)
            ]
        );
        assert_eq!((rows[0].input_tokens, rows[0].output_tokens), (30, 6));
    }
}

#[cfg(all(test, feature = "self-debug", feature = "skills"))]
mod tests {
    use littleguy_stores::task_skills::{FROM_GATE, NewTaskSkill, WriteUsage};

    use super::*;

    /// The decode of a snapshot through a JSON value, as the read did it
    /// before it decoded the state in one pass.
    fn through_a_value(text: &str) -> Result<Committed> {
        let value: serde_json::Value =
            serde_json::from_str(text).context("a state snapshot is not JSON")?;
        let Some(state) = value.get("state").filter(|state| state.is_object()) else {
            return Ok(Committed::Unknown);
        };
        let state = serde_json::from_value(state.clone()).context("decoding a state snapshot")?;
        Ok(Committed::State(Box::new(state)))
    }

    /// A state with a conversation, as the engine records it.
    fn a_state() -> AgentState {
        let mut state = AgentState::default();
        for n in 0..6 {
            state
                .transcript
                .push(autumn_harvest_agent::ChatMessage::text(
                    autumn_harvest_agent::ChatRole::User,
                    format!("message {n} with \"quotes\", a tab\tand é"),
                ));
            state
                .transcript
                .push(autumn_harvest_agent::ChatMessage::text(
                    autumn_harvest_agent::ChatRole::Assistant,
                    format!("answer {n}"),
                ));
        }
        state
    }

    /// What a decode gave, in a form that two decodes can compare.
    fn shown(decoded: Result<Committed>) -> String {
        match decoded {
            Ok(Committed::NoRun) => String::from("no run"),
            Ok(Committed::Unknown) => String::from("unknown"),
            Ok(Committed::State(state)) => format!("state {state:?}"),
            Err(error) => format!("error {error:#}"),
        }
    }

    #[test]
    fn a_snapshot_decodes_as_the_decode_through_a_value_does() {
        let state = serde_json::to_string(&a_state()).unwrap();
        let snapshots = [
            format!(r#"{{"state":{state},"stats":{{"ops":12}}}}"#),
            format!(r#"  {{"stats":{{"ops":12}},"state":{state}}}"#),
            String::from(r#"{"state":{},"stats":{}}"#),
            // The engine leaves out a snapshot that is too large.
            String::from(r#"{"__omitted":"too large","stats":{"ops":1}}"#),
            String::from(r#"{"state":null}"#),
            String::from(r#"{"state":[1,2]}"#),
            String::from(r#"{"state":"text"}"#),
            format!("[{state}]"),
            format!(r#"[{{"state":{state}}}]"#),
            String::from("null"),
            String::from(r#"{"state":{"transcript":"not a list"}}"#),
            format!(r#"{{"state":{state},"state":{{}}}}"#),
            String::from("{not json"),
            format!(r#"{{"state":{state}}} trailing"#),
        ];
        for text in &snapshots {
            assert_eq!(
                shown(decode_snapshot(text)),
                shown(through_a_value(text)),
                "{text}"
            );
        }
        let Ok(Committed::State(decoded)) = decode_snapshot(&snapshots[0]) else {
            panic!("the snapshot holds a state");
        };
        assert_eq!(*decoded, a_state());
    }

    /// Each task skill is one call of the agent, shown as `(task skills)`.
    #[test]
    fn the_spend_shows_the_task_skills_apart() {
        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        stores
            .add_task_skill(&NewTaskSkill {
                key: "k",
                source: FROM_GATE,
                task_digest: "t",
                metaskill: "m",
                text: "1. Do.",
                model: "vendor/model",
                usage: Some(WriteUsage {
                    input_tokens: 10,
                    output_tokens: 2,
                    cost_usd_micros: Some(9),
                }),
                at_ms: 50,
            })
            .unwrap();
        let rows = trial_spend(Some(&stores), 0).unwrap();
        let written: Vec<_> = rows
            .iter()
            .filter(|row| row.model == "vendor/model (task skills)")
            .collect();
        assert_eq!(written.len(), 1);
        assert_eq!((written[0].calls, written[0].cost_usd_micros), (1, 9));
        assert_eq!(trial_spend(Some(&stores), 51).unwrap().len(), 0);
    }

    /// Two prompt trial calls, of the models `p` (9) and `q` (5).
    #[cfg(feature = "prompt-optimizer")]
    fn add_prompt_trials(stores: &littleguy_stores::SqliteStores) -> Result<()> {
        use littleguy_stores::prompt_evals::{NewRun, OPTIMIZE, PromptTrial};
        let run = NewRun {
            kind: OPTIMIZE,
            skill: None,
            reason: "owner",
            trials: 5,
            margin: 100,
            k: 3,
            key: None,
            report: "{}",
        };
        let id = stores
            .queue_prompt_run(&run, 10)?
            .context("the run is queued")?;
        let trial = PromptTrial {
            case_id: String::from("a"),
            skill_load: None,
            arm: String::from("base"),
            side: String::from("train"),
            round: 0,
            score: 1000,
            status: 0,
            rounds: None,
            tokens: None,
            ms: 50,
            started_ms: 40,
            answer: None,
            trajectory: None,
        };
        let usage =
            |model: &str, cost_usd_micros: u64| littleguy_stores::prompt_evals::TrialUsage {
                model: String::from(model),
                calls: 1,
                input_tokens: 1,
                output_tokens: 1,
                cost_usd_micros,
                unpriced: 0,
            };
        stores.record_prompt_trial(id, &trial, &[usage("p", 9), usage("q", 5)])?;
        Ok(())
    }

    /// Each store of calls outside the ledger shows as its own rows, in
    /// one order: skill evals, prompt evals, vets, then task skills.
    #[test]
    fn the_spend_shows_each_store_outside_the_ledger() {
        use littleguy_stores::skill_drafts::DraftEvals;
        use littleguy_stores::skill_evals::{Arm, Trial, TrialUsage};
        use littleguy_stores::skill_vets::{NewVet, SKILL, VetUsage};

        let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
        let used = |model: &str, cost_usd_micros: u64| TrialUsage {
            model: String::from(model),
            calls: 2,
            input_tokens: 10,
            output_tokens: 5,
            cost_usd_micros,
            unpriced: 0,
        };
        let evals = DraftEvals {
            null_hypothesis: "I searched by hand.",
            evals: r#"[{"task":"t","checks":[{"contains":"x"}]}]"#,
        };
        stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals, 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let trial = Trial {
            case_no: 0,
            arm: Arm::With,
            score: 1000,
            status: 0,
            rounds: Some(2),
            tokens: Some(100),
            ms: 50,
            started_ms: 40,
            skill_load: None,
        };
        stores
            .record_skill_trial(run.id, &trial, &[used("a", 100), used("b", 300)])
            .unwrap();
        #[cfg(feature = "prompt-optimizer")]
        add_prompt_trials(&stores).unwrap();
        let vet = |model, at_ms| NewVet {
            subject: SKILL,
            name: "deploy",
            draft: Some(1),
            digest: "d",
            verdict: "clear",
            ops: "[]",
            note: None,
            prompt: "vet-1",
            model,
            usage: Some(VetUsage {
                input_tokens: 3,
                output_tokens: 1,
                cost_usd_micros: None,
            }),
            at_ms,
        };
        stores.add_vet(&vet("v", 40)).unwrap();
        // A vet with no call costs nothing and shows no row.
        stores
            .add_vet(&NewVet {
                usage: None,
                ..vet("", 41)
            })
            .unwrap();
        stores
            .add_task_skill(&NewTaskSkill {
                key: "k",
                source: FROM_GATE,
                task_digest: "t",
                metaskill: "m",
                text: "1. Do.",
                model: "w",
                usage: None,
                at_ms: 40,
            })
            .unwrap();
        let rows: Vec<_> = trial_spend(Some(&stores), 0)
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.model,
                    row.calls,
                    row.input_tokens,
                    row.cost_usd_micros,
                    row.unpriced_calls,
                )
            })
            .collect();
        let mut want = vec![
            (String::from("b (skill evals)"), 2, 10, 300, 0),
            (String::from("a (skill evals)"), 2, 10, 100, 0),
        ];
        if cfg!(feature = "prompt-optimizer") {
            want.push((String::from("p (prompt evals)"), 1, 1, 9, 0));
            want.push((String::from("q (prompt evals)"), 1, 1, 5, 0));
        }
        want.push((String::from("v (skill vet)"), 1, 3, 0, 1));
        want.push((String::from("w (task skills)"), 1, 0, 0, 1));
        assert_eq!(rows, want);
        assert_eq!(trial_spend(Some(&stores), 41).unwrap().len(), 0);
    }
}
