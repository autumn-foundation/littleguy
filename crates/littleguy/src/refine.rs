//! The refine loop of the assistant (M5.1, ADR 0013).
//!
//! A proposal is a profile overlay: a new system prompt, guardrails, tool
//! guidance or skills. The model of the assistant writes it from the tail
//! of the assistant transcript. The engine prompt of `ModelProposer` asks
//! for it, and the overlay store checks it against the ceilings of the
//! refine policy.
//!
//! A proposal never activates itself. It waits in the store until the
//! owner runs `lg refine activate`. The assistant reads the active overlay
//! at the start of each op, so the next message runs on it.
//!
//! The engine also ships the `agent_refine` workflow. It cannot read the
//! runs of a durable agent such as `assistant/<owner>`: its replay probe
//! reads `agent_loop` runs only. So this module asks the proposer once,
//! outside a workflow, and the owner is the selector.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use autumn_harvest_agent::{
    AgentHarness, AgentModel, ChatMessage, ChatRole, ContentPart, Dimension, Evidence,
    ModelProposer, OverlayProposer, OverlayStoreError, OverlayValidator, OverlayVersion,
    ProfileOverlay, ProfileOverlayStore, ProposeContext, ProposerReply, Provenance, Rollback,
    SqliteConnector, SqliteOverlayStore, StoredOverlay,
};
use littleguy_core::{ASSISTANT_KIND, RefineConfig, RefineDimension};
use tracing::Instrument as _;

use crate::protocol::{ExpectedPointer, OverlayEntry};

/// The file of the overlay store, next to the database.
pub const FILE_NAME: &str = "overlays.db";

/// The name of `overlays.db` after its rows move into a tenant database.
pub const IMPORTED_FILE: &str = "overlays.db.imported";

/// The tables of the overlay log, parents first.
const TABLES: [&str; 4] = [
    "harvest_agent_overlays",
    "harvest_agent_overlay_heads",
    "harvest_agent_overlay_activations",
    "harvest_agent_refine_policies",
];

/// The tables of the overlay log that only append. The heads change at
/// each move, so they are not here.
const APPEND_ONLY: [&str; 3] = [
    "harvest_agent_overlays",
    "harvest_agent_overlay_activations",
    "harvest_agent_refine_policies",
];

/// The operator id of a version that `lg refine propose` stores. The owner
/// still activates it, so a person decides each change.
pub const PROPOSER_ID: &str = "lg-refine";

/// The author of an overlay version that syncs the skills folder.
#[cfg(feature = "skills")]
pub const SKILLS_ID: &str = "lg-skills";

/// The author of the overlay that a trial of the prompt optimizer runs.
#[cfg(feature = "prompt-optimizer")]
pub const TRIAL_ID: &str = "lg-trial";

/// The attempts of one proposal. A reply that does not decode or does not
/// fit the ceilings gets its reason back on the next attempt.
pub const MAX_ATTEMPTS: u32 = 3;

/// The error text of a rollback with no earlier activation, when `active`
/// is the active version. It tells the owner what runs, and how to use the
/// config profile again.
#[must_use]
pub fn nothing_to_roll_back(active: Option<u64>) -> String {
    active.map_or_else(
        || String::from("no overlay is active, so rollback cannot move. The config profile runs"),
        |active| {
            format!(
                "no version was active before version {active}, so rollback cannot move. To \
                 use the config profile again, write {{}} to a file, store it with \
                 `lg refine put <file>`, and activate the new version"
            )
        },
    )
}

/// The error text for an unknown overlay `version`.
#[must_use]
pub fn unknown_version(version: u64) -> String {
    format!("no overlay version {version}")
}

/// `error` in the words of an owner. The engine says "the kind" in the
/// errors that an owner can get (issue #126). An owner does not know that
/// term. `active` is the active version before the call.
fn for_owner(error: OverlayStoreError, active: Option<u64>) -> anyhow::Error {
    match error {
        OverlayStoreError::UnknownVersion { version } => {
            anyhow::anyhow!(unknown_version(version.get()))
        }
        OverlayStoreError::NoEarlierActivation => anyhow::anyhow!(nothing_to_roll_back(active)),
        // Only a rollback gets here: an activation reads a conflict as a
        // refusal. Another process moved the pointer after the read.
        OverlayStoreError::Conflict { actual } => anyhow::anyhow!(
            "the active overlay moved to {} meanwhile, so the rollback did not move it",
            crate::client::show_version(actual.map(OverlayVersion::get))
        ),
        other => other.into(),
    }
}

/// The path of the overlay store for the database `db`.
#[must_use]
pub fn path_for(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(FILE_NAME)
}

/// Opens the overlay store in the durable `tenant` database (ADR 0017).
///
/// The replicator of the tenant is the one checkpointer of the file. So
/// each call of the store opens its own connection with the checkpoint off,
/// and closes it before it returns. The store keeps the guards of its
/// tables.
///
/// When the tenant database has no overlay row, the rows of `overlays.db`
/// beside `db` move into it. The old file then gets the name
/// [`IMPORTED_FILE`]. The owner can use it to go back. A crash after the
/// copy leaves `overlays.db` in place. The next start finds its rows in the
/// tenant database, and renames it then.
///
/// # Errors
///
/// Returns an error when the tenant file does not exist or does not open,
/// or the move fails. A failed copy copies no row and keeps the old name.
fn open_in_tenant(
    db: &Path,
    tenant: &Path,
    validator: Arc<dyn OverlayValidator>,
) -> Result<SqliteOverlayStore> {
    let file = tenant.to_path_buf();
    let connect: SqliteConnector = Arc::new(move || littleguy_stores::connect_shared(&file));
    // The store applies its schema and its guards through the connector.
    let store = SqliteOverlayStore::with_connector(Arc::clone(&connect), Arc::clone(&validator))
        .with_context(|| format!("opening the overlays in {}", tenant.display()))?;
    let old = path_for(db);
    if !old.exists() {
        return Ok(store);
    }
    let moved = import(&old, &connect, validator).with_context(|| {
        format!(
            "moving {} into the tenant database. Repair the file or move it away, then start again",
            old.display()
        )
    })?;
    if moved == Moved::Now {
        crate::paths::retire(&old, IMPORTED_FILE)?;
        tracing::info!(from = %old.display(), "the overlays moved into the tenant database");
    } else if moved == Moved::Before {
        crate::paths::retire(&old, IMPORTED_FILE)?;
        tracing::info!(from = %old.display(), "an earlier move of the overlays is complete");
    } else {
        tracing::warn!(
            file = %old.display(),
            "the tenant database already holds overlays, so the daemon does not read this file"
        );
    }
    Ok(store)
}

/// The outcome of a move of `overlays.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// This call copied the rows.
    Now,
    /// An earlier call copied the rows, and a crash stopped the rename.
    Before,
    /// The tenant database holds another log. Nothing moved.
    No,
}

/// Copies the overlay log of the file at `old` into the database of
/// `connect`, when that database holds no overlay row.
fn import(
    old: &Path,
    connect: &SqliteConnector,
    validator: Arc<dyn OverlayValidator>,
) -> Result<Moved> {
    let mut conn = connect()?;
    if littleguy_stores::tables_empty(&conn, &TABLES)? {
        // The open adds the tables that an older engine did not make.
        drop(SqliteOverlayStore::open(old, validator)?);
        if littleguy_stores::import_tables(&mut conn, old, &TABLES)? {
            return Ok(Moved::Now);
        }
    }
    // The tenant holds a log, so the daemon does not need `old`. A file
    // that does not read stays, and the start goes on.
    Ok(
        match littleguy_stores::holds_rows(&conn, old, &APPEND_ONLY) {
            Ok(true) => Moved::Before,
            Ok(false) => Moved::No,
            Err(error) => {
                tracing::warn!(%error, file = %old.display(), "the daemon cannot read this file");
                Moved::No
            }
        },
    )
}

/// The outcome of one proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposal {
    /// The proposer wrote a new overlay. It waits as `version`.
    Stored {
        /// The stored version.
        version: OverlayVersion,
        /// The overlay.
        overlay: ProfileOverlay,
    },
    /// The proposer kept the active overlay. Nothing was stored.
    Kept,
}

/// The outcome of one activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swap {
    /// The version is active now. `previous` was active before, if any. It
    /// equals the version when that version was already active.
    Moved {
        /// The version that was active before.
        previous: Option<u64>,
        /// The `seq` of this move, or the head as it stands when nothing
        /// moved. It is `None` when the daemon cannot tell that the head
        /// belongs to this move, when the read after the move fails, and
        /// before the first move.
        head: Option<u64>,
    },
    /// The pointer was not the expected one. Nothing changed.
    Refused {
        /// The active version after the refusal, if any.
        active: Option<u64>,
        /// The `seq` of the last move after the refusal, if any.
        head: Option<u64>,
    },
}

/// The outcome of one rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RolledBack {
    /// The version that was active.
    pub from: u64,
    /// The version that is active now.
    pub to: u64,
    /// The `seq` of the rollback, or `None` when the daemon cannot tell
    /// that the head belongs to it or cannot read it.
    pub head: Option<u64>,
}

/// The overlay store and the proposer of the assistant.
#[derive(Debug)]
pub struct Refine {
    store: Arc<SqliteOverlayStore>,
    settings: RefineConfig,
    proposer: ModelProposer,
    base: AgentHarness,
    /// The model of the proposer. [`Self::ask`] calls it too.
    #[cfg(any(feature = "prompt-optimizer", feature = "session-cases"))]
    model: Arc<dyn AgentModel>,
}

impl Refine {
    /// Opens the store for the database `db`: in the durable `tenant`
    /// database, or in `overlays.db` beside `db`. `base` is the harness of
    /// the assistant with no overlay store. It validates each overlay, and
    /// it gives the base profile.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not open, or the move of
    /// `overlays.db` fails.
    pub fn open(
        db: &Path,
        tenant: Option<&Path>,
        settings: &RefineConfig,
        base: &AgentHarness,
        model: Arc<dyn AgentModel>,
    ) -> Result<Self> {
        let validator: Arc<dyn OverlayValidator> = Arc::new(base.clone());
        let store = if let Some(tenant) = tenant {
            open_in_tenant(db, tenant, validator)?
        } else {
            let path = path_for(db);
            SqliteOverlayStore::open(&path, validator)
                .with_context(|| format!("opening {}", path.display()))?
        };
        Ok(Self::with_store(store, settings, base, model))
    }

    /// [`Self::open`] over a store that is open. A test seam.
    #[must_use]
    pub fn with_store(
        store: SqliteOverlayStore,
        settings: &RefineConfig,
        base: &AgentHarness,
        model: Arc<dyn AgentModel>,
    ) -> Self {
        Self {
            store: Arc::new(store),
            settings: settings.clone(),
            #[cfg(any(feature = "prompt-optimizer", feature = "session-cases"))]
            model: Arc::clone(&model),
            proposer: ModelProposer::new(model),
            base: base.clone(),
        }
    }

    /// The store, for [`AgentHarness::overlay_store`].
    #[must_use]
    pub fn store(&self) -> Arc<dyn ProfileOverlayStore> {
        Arc::clone(&self.store) as Arc<dyn ProfileOverlayStore>
    }

    /// Asks the proposer for an overlay from `transcript`, and stores it.
    ///
    /// # Errors
    ///
    /// Returns an error when the model fails, when no attempt gives a valid
    /// overlay, or when the store fails.
    pub async fn propose(&self, transcript: &[ChatMessage]) -> Result<Proposal> {
        let span = crate::telemetry::refine_span();
        let proposed = self.proposed(transcript).instrument(span.clone()).await;
        let outcome = match &proposed {
            Ok(Proposal::Stored { .. }) => "stored",
            Ok(Proposal::Kept) => "kept",
            Err(_) => "failed",
        };
        crate::telemetry::refine_ended(&span, outcome);
        tracing::info!(outcome, "a refine run ended");
        proposed
    }

    /// The steps of [`Self::propose`], inside its span.
    async fn proposed(&self, transcript: &[ChatMessage]) -> Result<Proposal> {
        if transcript.is_empty() {
            bail!("the assistant has no transcript yet: talk to it first");
        }
        let profile = self
            .base
            .agent_profile(ASSISTANT_KIND)
            .context("the assistant has no profile")?;
        let policy = self.store.policy(ASSISTANT_KIND).await?.policy;
        let ceilings = policy.ceilings.resolve(&profile);
        let current = self
            .store
            .active(ASSISTANT_KIND)
            .await?
            .map(|stored| stored.overlay().clone())
            .unwrap_or_default();
        let evidence = evidence(transcript, self.settings.messages);
        let dimension = match self.settings.dimension {
            RefineDimension::Inv => Dimension::Inv,
            RefineDimension::Dom => Dimension::Dom,
        };
        let mut rejection: Option<String> = None;
        for attempt in 1..=MAX_ATTEMPTS {
            tracing::Span::current().record("lg.attempts", i64::from(attempt));
            let reply = {
                let mut context =
                    ProposeContext::new(dimension, &evidence, &profile, &ceilings, &current);
                context.attempt = attempt;
                context.rejection = rejection.as_deref();
                self.proposer
                    .propose(&context)
                    .await
                    .map_err(|error| anyhow::anyhow!("the proposer failed: {error}"))?
            };
            let mut overlay = match decode(reply) {
                Ok(overlay) => overlay,
                Err(reason) => {
                    rejection = Some(reason);
                    continue;
                }
            };
            // The skills come from the skills folder only (ADR 0024). A
            // proposal keeps the active ones, whatever it says.
            overlay.skills.clone_from(&current.skills);
            if overlay == current {
                return Ok(Proposal::Kept);
            }
            let provenance = Provenance::operator(PROPOSER_ID);
            match self.store.put(ASSISTANT_KIND, &overlay, provenance).await {
                Ok(version) => return Ok(Proposal::Stored { version, overlay }),
                Err(OverlayStoreError::Overlay(error)) => rejection = Some(error.to_string()),
                Err(error) => return Err(error.into()),
            }
        }
        bail!(
            "the proposer gave no valid overlay in {MAX_ATTEMPTS} attempts. The last reason: {}",
            rejection.unwrap_or_default()
        )
    }

    /// The pointer, then every version, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub async fn list(&self) -> Result<(ExpectedPointer, Vec<OverlayEntry>)> {
        let pointer = self.pointer().await?;
        let entries = self
            .store
            .list(ASSISTANT_KIND)
            .await?
            .iter()
            .map(|stored| entry(stored, pointer.active))
            .collect();
        Ok((pointer, entries))
    }

    /// The version `version` and its overlay as JSON, or `None`.
    ///
    /// # Errors
    ///
    /// Returns an error for version 0, or when the store fails.
    pub async fn show(&self, version: u64) -> Result<Option<(OverlayEntry, String)>> {
        let number = number(version)?;
        let Some(stored) = self.store.get(ASSISTANT_KIND, number).await? else {
            return Ok(None);
        };
        let active = self.active().await?;
        let json = serde_json::to_string_pretty(stored.overlay())?;
        Ok(Some((entry(&stored, active), json)))
    }

    /// Stores the overlay JSON `text` as a new version by `owner`. It does
    /// not activate it.
    ///
    /// # Errors
    ///
    /// Returns an error when the text is not an overlay, when the overlay
    /// does not fit the ceilings, or when the store fails.
    pub async fn put(&self, text: &str, owner: &str) -> Result<u64> {
        let overlay: ProfileOverlay =
            serde_json::from_str(text).context("the text is not overlay JSON")?;
        let version = self
            .store
            .put(ASSISTANT_KIND, &overlay, Provenance::operator(owner))
            .await?;
        Ok(version.get())
    }

    /// Makes `version` the active version, by `owner`.
    ///
    /// With `expected`, the pointer moves only when its active version and
    /// its last move are still the ones that the caller read. The store
    /// checks both in the swap transaction, so any move after the read
    /// refuses the activation, also a move away and back. With no
    /// `expected`, the active version just before the swap is the expected
    /// one.
    ///
    /// [`Swap::Moved`] names the head of this move, so a caller can tell a
    /// later move away and back from no move. `own_head` says why the
    /// head is left out when another move may come after this one.
    ///
    /// # Errors
    ///
    /// Returns an error for version 0, as the version or as the expected
    /// active version, for an unknown version, for one that no longer fits
    /// the ceilings, or when the store fails before the swap. A pointer
    /// that is not the expected one is [`Swap::Refused`], not an error. A
    /// failed read after the swap leaves the head out, since the move
    /// stands.
    pub async fn activate(
        &self,
        version: u64,
        expected: Option<ExpectedPointer>,
        owner: &str,
    ) -> Result<Swap> {
        let number = number(version)?;
        let actor = Provenance::operator(owner);
        let (before, moved) = if let Some(expected) = expected {
            let active = expected.active.map(self::number).transpose()?;
            let moved = self
                .store
                .activate_guarded(ASSISTANT_KIND, number, active, expected.head, actor)
                .await;
            (expected, moved)
        } else {
            // One read gives the version and the head together, so the
            // head of this move can be checked after the swap.
            let before = self.pointer().await?;
            let active = before.active.map(self::number).transpose()?;
            let moved = self
                .store
                .activate(ASSISTANT_KIND, number, active, actor)
                .await;
            (before, moved)
        };
        match moved {
            Ok(()) => Ok(Swap::Moved {
                previous: before.active,
                head: self.head_after(before, version).await,
            }),
            // The pointer is read again, whole: `actual` alone has no head.
            Err(OverlayStoreError::Conflict { .. }) => {
                let now = self.pointer().await?;
                Ok(Swap::Refused {
                    active: now.active,
                    head: now.head,
                })
            }
            Err(error) => Err(for_owner(error, before.active)),
        }
    }

    /// Activates the version that was active before the current one, by
    /// `owner`. A second rollback undoes the first. It goes back one move
    /// only.
    ///
    /// # Errors
    ///
    /// Returns an error when no earlier activation exists, or when the store
    /// fails before the swap. A failed read after the swap leaves the head
    /// out, since the rollback stands.
    pub async fn rollback(&self, owner: &str) -> Result<RolledBack> {
        let before = self.pointer().await?;
        let Rollback { from, to } = self
            .store
            .rollback(ASSISTANT_KIND, Provenance::operator(owner))
            .await
            .map_err(|error| for_owner(error, before.active))?;
        let from = from.get();
        let to = to.get();
        // The rollback moves from the last move that the store reads. It is
        // the move of `before` unless another process moved in between, and
        // then `own_head` gives `None`.
        let before = ExpectedPointer {
            active: Some(from),
            head: before.head,
        };
        Ok(RolledBack {
            from,
            to,
            head: self.head_after(before, to).await,
        })
    }

    /// Runs `overlay` from the next op: it stores the overlay with the
    /// skills of the active one, and activates it. Only a trial of the
    /// prompt optimizer calls it, on the temp database of the trial (ADR
    /// `a-prompt-edit-proves-itself`). Returns the new version.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine refuses the overlay, or when the
    /// store fails.
    #[cfg(feature = "prompt-optimizer")]
    pub async fn use_overlay(&self, mut overlay: ProfileOverlay) -> Result<u64> {
        let active = self.store.active(ASSISTANT_KIND).await?;
        // The skills come from the skills folder of the trial (ADR 0024).
        overlay.skills = active
            .as_ref()
            .map(|stored| stored.overlay().skills.clone())
            .unwrap_or_default();
        let provenance = || Provenance::operator(TRIAL_ID);
        let version = self
            .store
            .put(ASSISTANT_KIND, &overlay, provenance())
            .await?;
        self.store
            .activate(
                ASSISTANT_KIND,
                version,
                active.map(|stored| stored.version()),
                provenance(),
            )
            .await?;
        Ok(version.get())
    }

    /// Makes `skills` the skills of the active overlay: it stores a new
    /// version with every other part kept, and activates it. Returns the
    /// new version, or `None` when the skills are already active.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine refuses the overlay, when the
    /// pointer moved meanwhile, or when the store fails.
    #[cfg(feature = "skills")]
    pub async fn set_skills(
        &self,
        skills: std::collections::BTreeMap<String, autumn_harvest_agent::SkillText>,
    ) -> Result<Option<u64>> {
        let active = self.store.active(ASSISTANT_KIND).await?;
        let mut overlay = active
            .as_ref()
            .map(|stored| stored.overlay().clone())
            .unwrap_or_default();
        if overlay.skills == skills {
            return Ok(None);
        }
        overlay.skills = skills;
        let provenance = || Provenance::operator(SKILLS_ID);
        let version = self
            .store
            .put(ASSISTANT_KIND, &overlay, provenance())
            .await?;
        self.store
            .activate(
                ASSISTANT_KIND,
                version,
                active.map(|stored| stored.version()),
                provenance(),
            )
            .await?;
        Ok(Some(version.get()))
    }

    /// The active version and the `seq` of the last move, from one read.
    ///
    /// Each move logs a row in its swap transaction, so the last row names
    /// the active version and the head together. Two reads could pair an
    /// old version with a newer head. Before the first move, the log is
    /// empty, and the store names the active version.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub async fn pointer(&self) -> Result<ExpectedPointer> {
        Ok(match self.store.last_activation(ASSISTANT_KIND).await? {
            Some(last) => ExpectedPointer {
                active: Some(last.to().get()),
                head: Some(last.seq()),
            },
            None => ExpectedPointer {
                active: self.active().await?,
                head: None,
            },
        })
    }

    /// The head of a move to `version` from `before`, from a read right
    /// after the swap. `own_head` says when the head counts.
    ///
    /// The swap has committed by now. So a failed read never fails the
    /// call: the answer leaves the head out, as when the daemon cannot
    /// tell. An error would invite a retry, and a retry moves the pointer
    /// again or reads the own move as someone else's.
    async fn head_after(&self, before: ExpectedPointer, version: u64) -> Option<u64> {
        match self.pointer().await {
            Ok(now) => own_head(before, version, now),
            Err(error) => {
                tracing::warn!(
                    error = %format!("{error:#}"),
                    "the overlay moved, but reading its head failed"
                );
                None
            }
        }
    }

    /// The number of the active version, or `None`.
    async fn active(&self) -> Result<Option<u64>> {
        Ok(self
            .store
            .active(ASSISTANT_KIND)
            .await?
            .map(|stored| stored.version().get()))
    }
}

/// The head of a move to `version` from the pointer `before`, given the
/// pointer `now` that the daemon reads right after the move.
///
/// The engine returns no `seq` from a swap, so the daemon reads the pointer
/// again in the same job. The loop runs one job at a time, but another
/// process on the same store can move the pointer in between. So the head
/// counts only when `now` is exactly this move: the version is the one just
/// made active, and the head is one past the head of `before`, because the
/// store numbers the moves of a kind 1, 2, 3 and so on. A swap to the
/// active version logs no move, so then the head must not have changed.
/// Any other move after this one makes the head differ, and the answer
/// leaves the head out. It never names the head of a later move.
fn own_head(before: ExpectedPointer, version: u64, now: ExpectedPointer) -> Option<u64> {
    let expected = if before.active == Some(version) {
        before.head
    } else {
        before.head.map_or(Some(1), |head| head.checked_add(1))
    };
    if now.active == Some(version) && now.head == expected {
        now.head
    } else {
        None
    }
}

/// The overlay version `version`, or an error for 0.
fn number(version: u64) -> Result<OverlayVersion> {
    OverlayVersion::new(version).context("overlay versions start at 1")
}

/// The overlay in `reply`, or why it does not decode.
fn decode(reply: ProposerReply) -> Result<ProfileOverlay, String> {
    match reply {
        ProposerReply::Overlay(overlay) => Ok(overlay),
        ProposerReply::Json(text) => serde_json::from_str(&text)
            .map_err(|error| format!("the reply is not overlay JSON: {error}")),
    }
}

/// The list entry of `stored`.
fn entry(stored: &StoredOverlay, active: Option<u64>) -> OverlayEntry {
    let version = stored.version().get();
    OverlayEntry {
        version,
        author: stored.provenance().to_string(),
        created_at: crate::stamp::rfc3339(stored.created_at()),
        active: active == Some(version),
        parts: parts(stored.overlay()),
    }
}

/// The names of the parts that `overlay` sets, in key order.
#[must_use]
pub fn parts(overlay: &ProfileOverlay) -> Vec<String> {
    match serde_json::to_value(overlay) {
        Ok(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// The evidence text of the last `messages` messages of `transcript`.
///
/// Each message is one block, headed by its role, and each block is whole.
/// The owner bounds the evidence with `[refine] messages`.
#[must_use]
pub fn evidence(transcript: &[ChatMessage], messages: u32) -> Evidence {
    let keep = usize::try_from(messages).unwrap_or(usize::MAX);
    let start = transcript.len().saturating_sub(keep);
    let blocks: Vec<String> = transcript[start..].iter().map(block).collect();
    Evidence::text(blocks.join("\n\n"))
}

/// One message as an evidence block.
fn block(message: &ChatMessage) -> String {
    let role = match message.role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Tool => "tool",
    };
    let parts: Vec<String> = message
        .content
        .iter()
        .map(|part| match part {
            ContentPart::Text(text) => text.clone(),
            ContentPart::ToolCall {
                name, arguments, ..
            } => format!("(calls {name}: {arguments})"),
            ContentPart::ToolResult { content, .. } => format!("(result: {content})"),
        })
        .collect();
    format!("[{role}]\n{}", parts.join("\n"))
}

#[cfg(any(feature = "prompt-optimizer", feature = "session-cases"))]
mod ask;
#[cfg(feature = "prompt-optimizer")]
mod optimize;

#[cfg(feature = "prompt-optimizer")]
pub use optimize::{control_of, has_prompt_edit};

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use autumn_harvest_agent::{
        AgentError, AgentProfile, BoxFuture, ChatRequest, ChatResponse, StopReason, TokenUsage,
    };

    use super::*;

    /// Issue #126: no engine error that an owner gets says "the kind".
    #[test]
    fn owner_errors_name_no_engine_term() {
        let v3 = OverlayVersion::new(3);
        let texts = [
            for_owner(
                OverlayStoreError::UnknownVersion {
                    version: v3.unwrap(),
                },
                None,
            ),
            for_owner(OverlayStoreError::NoEarlierActivation, None),
            for_owner(OverlayStoreError::NoEarlierActivation, Some(3)),
            for_owner(OverlayStoreError::Conflict { actual: v3 }, Some(2)),
        ]
        .map(|error| error.to_string());
        assert_eq!(texts[0], "no overlay version 3");
        assert_eq!(
            texts[3],
            "the active overlay moved to v3 meanwhile, so the rollback did not move it"
        );
        for text in texts {
            assert!(!text.contains("kind"), "{text}");
        }
    }

    /// A model that gives each scripted reply in turn, and records each
    /// request.
    #[derive(Debug, Default)]
    pub struct Script {
        replies: Mutex<Vec<String>>,
        pub failure: Mutex<Option<AgentError>>,
        seen: Mutex<Vec<ChatRequest>>,
    }

    impl Script {
        fn new(replies: &[&str]) -> Arc<Self> {
            Arc::new(Self {
                replies: Mutex::new(replies.iter().rev().map(|&r| r.to_owned()).collect()),
                seen: Mutex::new(Vec::new()),
                failure: Mutex::default(),
            })
        }

        pub fn requests(&self) -> Vec<ChatRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl AgentModel for Script {
        fn chat<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            Box::pin(async move {
                self.seen.lock().unwrap().push(request.clone());
                let failure = self.failure.lock().unwrap().take();
                if let Some(error) = failure {
                    return Err(error);
                }
                let text = self.replies.lock().unwrap().pop().unwrap_or_default();
                Ok(ChatResponse {
                    content: vec![ContentPart::Text(text)],
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::new(1, 1),
                })
            })
        }
    }

    fn base(model: Arc<dyn AgentModel>) -> AgentHarness {
        AgentHarness::new(model).agent(AgentProfile::new(ASSISTANT_KIND).system("be brief"))
    }

    pub fn refine(replies: &[&str]) -> (Refine, Arc<Script>) {
        let script = Script::new(replies);
        let model: Arc<dyn AgentModel> = script.clone();
        let base = base(Arc::clone(&model));
        let store = SqliteOverlayStore::open_in_memory(Arc::new(base.clone())).unwrap();
        let refine = Refine::with_store(store, &RefineConfig::default(), &base, model);
        (refine, script)
    }

    fn talk() -> Vec<ChatMessage> {
        vec![
            ChatMessage::text(ChatRole::User, "what is on today"),
            ChatMessage::text(ChatRole::Assistant, "You have a long answer."),
        ]
    }

    const GUIDE: &str = r#"{"guardrails": "Answer in one sentence."}"#;

    #[tokio::test]
    async fn a_proposal_waits_until_the_owner_activates_it() {
        let (refine, script) = refine(&[GUIDE]);
        let proposal = refine.propose(&talk()).await.unwrap();
        let Proposal::Stored { version, overlay } = proposal else {
            panic!("expected a stored proposal, got {proposal:?}");
        };
        assert_eq!(version.get(), 1);
        assert_eq!(
            overlay.guardrails.as_deref(),
            Some("Answer in one sentence.")
        );
        let (pointer, entries) = refine.list().await.unwrap();
        let active = pointer.active;
        assert_eq!(active, None, "a proposal never activates itself");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].author, format!("operator:{PROPOSER_ID}"));
        assert_eq!(entries[0].parts, vec![String::from("guardrails")]);
        let request = &script.requests()[0];
        let sent = format!("{:?}", request.messages);
        assert!(sent.contains("You have a long answer."), "{sent}");

        assert_eq!(
            refine.activate(1, None, "mark").await.unwrap(),
            Swap::Moved {
                previous: None,
                head: Some(1),
            }
        );
        let (pointer, entries) = refine.list().await.unwrap();
        let active = pointer.active;
        assert_eq!(active, Some(1));
        assert!(entries[0].active);
    }

    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn skills_sync_once_and_a_proposal_cannot_change_them() {
        use autumn_harvest_agent::SkillText;
        use std::collections::BTreeMap;
        // The proposer drops the skills and adds one of its own.
        let (refine, _) = refine(&[
            r#"{"guardrails": "Be short.", "skills": {"rogue": {"summary": "Mine.", "body": "x"}}}"#,
        ]);
        let skills = BTreeMap::from([(
            String::from("deploy"),
            SkillText::new("Ship the site.", "1. Build."),
        )]);
        assert_eq!(refine.set_skills(skills.clone()).await.unwrap(), Some(1));
        assert_eq!(
            refine.set_skills(skills.clone()).await.unwrap(),
            None,
            "no change"
        );
        let (pointer, entries) = refine.list().await.unwrap();
        let active = pointer.active;
        assert_eq!(active, Some(1), "a skills sync activates its version");
        assert_eq!(entries[0].author, format!("operator:{SKILLS_ID}"));

        let Proposal::Stored { overlay, .. } = refine.propose(&talk()).await.unwrap() else {
            panic!("expected a stored proposal");
        };
        assert_eq!(overlay.guardrails.as_deref(), Some("Be short."));
        assert_eq!(
            overlay.skills, skills,
            "the active skills stay, the rogue one goes"
        );
    }

    #[tokio::test]
    async fn a_bad_reply_gets_its_reason_on_the_next_attempt() {
        let (refine, script) = refine(&["not json", GUIDE]);
        let proposal = refine.propose(&talk()).await.unwrap();
        assert!(matches!(proposal, Proposal::Stored { .. }));
        let requests = script.requests();
        assert_eq!(requests.len(), 2);
        let retry = format!("{:?}", requests[1].messages);
        assert!(retry.contains("not overlay JSON"), "{retry}");
    }

    #[tokio::test]
    async fn an_overlay_above_the_ceilings_is_never_stored() {
        let high = r#"{"max_steps": 100000}"#;
        let (refine, script) = refine(&[high, high, high]);
        let error = refine.propose(&talk()).await.unwrap_err().to_string();
        assert!(error.contains("no valid overlay in 3 attempts"), "{error}");
        assert_eq!(script.requests().len(), 3);
        assert_eq!(refine.list().await.unwrap().1.len(), 0);
    }

    #[tokio::test]
    async fn keep_base_stores_nothing() {
        let (refine, _) = refine(&[autumn_harvest_agent::KEEP_BASE]);
        assert_eq!(refine.propose(&talk()).await.unwrap(), Proposal::Kept);
        assert_eq!(refine.list().await.unwrap().1.len(), 0);
    }

    #[tokio::test]
    async fn an_empty_transcript_asks_nothing() {
        let (refine, script) = refine(&[GUIDE]);
        let error = refine.propose(&[]).await.unwrap_err().to_string();
        assert!(error.contains("no transcript"), "{error}");
        assert_eq!(script.requests().len(), 0);
    }

    #[tokio::test]
    async fn the_owner_puts_shows_and_rolls_back_versions() {
        let (refine, _) = refine(&[]);
        assert_eq!(refine.put(GUIDE, "mark").await.unwrap(), 1);
        assert_eq!(refine.put("{}", "mark").await.unwrap(), 2);
        assert!(refine.put("{\"colour\": 1}", "mark").await.is_err());
        refine.activate(1, None, "mark").await.unwrap();
        refine.activate(2, None, "mark").await.unwrap();
        let back = refine.rollback("mark").await.unwrap();
        assert_eq!((back.from, back.to, back.head), (2, 1, Some(3)));
        assert_eq!(refine.pointer().await.unwrap().head, back.head);
        let (entry, json) = refine.show(1).await.unwrap().unwrap();
        assert!(entry.active);
        assert_eq!(entry.author, "operator:mark");
        assert!(json.contains("Answer in one sentence."), "{json}");
        assert!(refine.show(9).await.unwrap().is_none());
        assert!(refine.show(0).await.is_err());
        assert!(refine.activate(9, None, "mark").await.is_err());
    }

    /// Breaks each read of the last move after the next move. A trigger
    /// logs a row behind each move, and the actor kind of that row does
    /// not decode.
    fn break_reads_after_a_move(path: &Path) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER break_reads AFTER INSERT ON harvest_agent_overlay_activations
             WHEN NEW.actor_kind <> 'broken'
             BEGIN
                 INSERT INTO harvest_agent_overlay_activations
                     (kind, seq, from_version, to_version, actor_kind, actor, activated_at_ms)
                 VALUES (NEW.kind, NEW.seq + 1, NULL, NEW.to_version, 'broken', 'x', 0);
             END;",
        )
        .unwrap();
    }

    #[tokio::test]
    async fn a_move_stands_when_the_read_after_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overlays.db");
        let refine = opened(&dir.path().join("lg.db"), None).unwrap();
        for _ in 0..3 {
            refine.put(GUIDE, "mark").await.unwrap();
        }
        refine.activate(1, None, "mark").await.unwrap();
        refine.activate(2, None, "mark").await.unwrap();
        break_reads_after_a_move(&path);

        // The rollback commits, so it answers with no head, not an error.
        let back = refine.rollback("mark").await.unwrap();
        assert_eq!((back.from, back.to, back.head), (2, 1, None));
        assert!(refine.pointer().await.is_err());
        // The guarded move commits too. The trigger row is the head now.
        let expected = ExpectedPointer {
            active: Some(1),
            head: Some(4),
        };
        assert_eq!(
            refine.activate(3, Some(expected), "mark").await.unwrap(),
            Swap::Moved {
                previous: Some(1),
                head: None,
            }
        );
        assert!(refine.show(3).await.unwrap().unwrap().0.active);
        // A read that fails before the move is an error, and nothing moves.
        assert!(refine.activate(2, None, "mark").await.is_err());
        assert!(refine.show(3).await.unwrap().unwrap().0.active);
    }

    /// The refine state of the assistant for the database `db`, with no
    /// scripted reply. With `tenant`, the overlays live in that file.
    pub fn opened(db: &Path, tenant: Option<&Path>) -> Result<Refine> {
        let model: Arc<dyn AgentModel> = Script::new(&[]);
        let base = base(Arc::clone(&model));
        Refine::open(db, tenant, &RefineConfig::default(), &base, model)
    }

    /// A tenant file in WAL mode with the checkpoint off. The connection
    /// stays open, as the replicator of the tenant does.
    fn keeper(path: &Path) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = wal", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute_batch("CREATE TABLE keeper (x INTEGER)")
            .unwrap();
        conn
    }

    /// The number of rows in `table` of the file at `path`.
    fn rows(path: &Path, table: &str) -> i64 {
        rusqlite::Connection::open(path)
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[tokio::test]
    async fn a_tenant_store_leaves_the_checkpoint_to_the_keeper() {
        let dir = tempfile::tempdir().unwrap();
        let tenant = dir.path().join("mark.db");
        let keeper = keeper(&tenant);
        let refine = opened(&dir.path().join("lg.db"), Some(&tenant)).unwrap();
        // Enough writes to pass the default checkpoint of 1000 pages.
        for _ in 0..600 {
            refine.put(GUIDE, "mark").await.unwrap();
        }
        refine.activate(600, None, "mark").await.unwrap();
        drop(refine);
        // Each call closed its own connection, and none checkpointed.
        let frames: i64 = keeper
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| row.get(1))
            .unwrap();
        assert!(
            frames > 1_000,
            "the WAL lost frames to a checkpoint: {frames}"
        );
        assert!(
            !dir.path().join(FILE_NAME).exists(),
            "no overlays.db with durability"
        );
        let again = opened(&dir.path().join("lg.db"), Some(&tenant)).unwrap();
        assert_eq!(again.pointer().await.unwrap().active, Some(600));
        drop(keeper);
    }

    #[tokio::test]
    async fn a_tenant_store_needs_the_tenant_file() {
        let dir = tempfile::tempdir().unwrap();
        let tenant = dir.path().join("mark.db");
        assert!(opened(&dir.path().join("lg.db"), Some(&tenant)).is_err());
        assert!(!tenant.exists(), "the store creates no tenant file");
    }

    #[tokio::test]
    async fn overlays_db_moves_into_the_tenant_once() {
        use autumn_harvest_agent::RefinePolicy;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let old = dir.path().join(FILE_NAME);
        {
            let local = opened(&db, None).unwrap();
            local.put(GUIDE, "mark").await.unwrap();
            local.put("{}", "mark").await.unwrap();
            local.activate(1, None, "mark").await.unwrap();
            local.activate(2, None, "mark").await.unwrap();
            local
                .store()
                .set_policy(
                    ASSISTANT_KIND,
                    &RefinePolicy::default(),
                    None,
                    Provenance::operator("mark"),
                )
                .await
                .unwrap();
        }
        let tenant = dir.path().join("mark.db");
        let keeper = keeper(&tenant);
        let refine = opened(&db, Some(&tenant)).unwrap();
        assert!(!old.exists(), "the old file takes a new name");
        assert!(dir.path().join(IMPORTED_FILE).exists());
        let wal = dir.path().join(format!("{FILE_NAME}-wal"));
        assert!(!wal.exists(), "no WAL of the old file stays");
        // The copy left its frames in the WAL of the tenant.
        let frames: i64 = keeper
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| row.get(1))
            .unwrap();
        assert!(frames > 0, "the copy checkpointed the tenant");
        // The versions, the pointer, the moves and the policy log moved.
        let (pointer, entries) = refine.list().await.unwrap();
        assert_eq!(pointer.active, Some(2));
        assert_eq!(pointer.head, Some(2));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].author, "operator:mark");
        assert_eq!(rows(&tenant, "harvest_agent_refine_policies"), 1);
        // The counters move too. The store does not use a version number
        // again.
        assert_eq!(refine.put("{}", "mark").await.unwrap(), 3);
        let back = refine.rollback("mark").await.unwrap();
        assert_eq!((back.from, back.to, back.head), (2, 1, Some(3)));
        // The guards of the log hold in the tenant database.
        let conn = rusqlite::Connection::open(&tenant).unwrap();
        for (change, guard) in [
            (
                "UPDATE harvest_agent_overlays SET author = 'x'",
                "append-only",
            ),
            (
                "INSERT OR REPLACE INTO harvest_agent_overlays
                 SELECT kind, version, x'00', author_kind, author, created_at_ms
                 FROM harvest_agent_overlays WHERE version = 1",
                "append-only",
            ),
            (
                "DELETE FROM harvest_agent_overlays WHERE version = 1",
                "keeps its active version",
            ),
            ("DELETE FROM harvest_agent_overlay_heads", "keeps its rows"),
            (
                "UPDATE harvest_agent_overlay_activations SET actor = 'x'",
                "append-only",
            ),
            (
                "INSERT OR REPLACE INTO harvest_agent_overlay_activations
                 SELECT * FROM harvest_agent_overlay_activations WHERE seq = 1",
                "append-only",
            ),
            (
                "UPDATE harvest_agent_refine_policies SET actor = 'x'",
                "append-only",
            ),
        ] {
            let error = conn.execute(change, []).unwrap_err().to_string();
            assert!(error.contains(guard), "{change}: {error}");
        }
        drop(conn);
        drop(refine);

        // A crash after the copy leaves overlays.db in place. The next start
        // finds its rows in the tenant, and renames it. No row doubles.
        std::fs::copy(dir.path().join(IMPORTED_FILE), &old).unwrap();
        let refine = opened(&db, Some(&tenant)).unwrap();
        assert!(!old.exists(), "the next start completes the move");
        assert!(dir.path().join(IMPORTED_FILE).exists());
        assert!(
            dir.path().join(format!("{IMPORTED_FILE}.2")).exists(),
            "the rename replaces no file"
        );
        assert_eq!(refine.list().await.unwrap().1.len(), 3);
        drop(refine);

        // A later overlays.db with other rows stays unread.
        opened(&db, None).unwrap().put(GUIDE, "mark").await.unwrap();
        let refine = opened(&db, Some(&tenant)).unwrap();
        assert!(old.exists(), "a second file stays");
        assert_eq!(refine.list().await.unwrap().1.len(), 3);
        drop(keeper);
    }

    #[tokio::test]
    async fn a_tenant_with_a_log_takes_no_part_of_another() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let old = dir.path().join(FILE_NAME);
        {
            let local = opened(&db, None).unwrap();
            local.put("{}", "mark").await.unwrap();
            local
                .store()
                .set_policy(
                    ASSISTANT_KIND,
                    &autumn_harvest_agent::RefinePolicy::default(),
                    None,
                    Provenance::operator("mark"),
                )
                .await
                .unwrap();
        }
        // The tenant holds another version 1 and no policy row. A start
        // without overlays.db makes it.
        let tenant = dir.path().join("mark.db");
        let keeper = keeper(&tenant);
        std::fs::rename(&old, dir.path().join("aside.db")).unwrap();
        opened(&db, Some(&tenant))
            .unwrap()
            .put(GUIDE, "mark")
            .await
            .unwrap();
        std::fs::rename(dir.path().join("aside.db"), &old).unwrap();

        let refine = opened(&db, Some(&tenant)).unwrap();
        assert!(old.exists(), "the old file keeps its name");
        assert_eq!(rows(&tenant, "harvest_agent_refine_policies"), 0);
        let (_, json) = refine.show(1).await.unwrap().unwrap();
        assert!(json.contains("Answer in one sentence."), "{json}");
        drop(keeper);
    }

    #[tokio::test]
    async fn an_old_file_from_an_older_engine_moves_with_its_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        {
            let local = opened(&db, None).unwrap();
            local.put(GUIDE, "mark").await.unwrap();
            local.activate(1, None, "mark").await.unwrap();
        }
        // An older engine had no move log and no policy log.
        rusqlite::Connection::open(path_for(&db))
            .unwrap()
            .execute_batch(
                "DROP TABLE harvest_agent_overlay_activations;
                 DROP TABLE harvest_agent_refine_policies;",
            )
            .unwrap();
        let tenant = dir.path().join("mark.db");
        let keeper = keeper(&tenant);
        let refine = opened(&db, Some(&tenant)).unwrap();
        let pointer = refine.pointer().await.unwrap();
        assert_eq!((pointer.active, pointer.head), (Some(1), None));
        assert!(dir.path().join(IMPORTED_FILE).exists());
        drop(keeper);
    }

    #[tokio::test]
    async fn an_overlays_db_that_does_not_read_stops_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        std::fs::write(path_for(&db), "not a database file at all, just text").unwrap();
        let tenant = dir.path().join("mark.db");
        let keeper = keeper(&tenant);
        let error = format!("{:#}", opened(&db, Some(&tenant)).unwrap_err());
        assert!(
            error.contains(FILE_NAME),
            "the error names the file: {error}"
        );
        assert!(
            error.contains("Repair the file"),
            "the error says what to do"
        );
        assert!(path_for(&db).exists());

        // Beside a tenant with a log, the daemon does not need the file, so
        // the start goes on and the file stays.
        let aside = dir.path().join("aside.db");
        std::fs::rename(path_for(&db), &aside).unwrap();
        opened(&db, Some(&tenant))
            .unwrap()
            .put(GUIDE, "mark")
            .await
            .unwrap();
        std::fs::rename(&aside, path_for(&db)).unwrap();
        let refine = opened(&db, Some(&tenant)).unwrap();
        assert_eq!(refine.list().await.unwrap().1.len(), 1);
        assert!(path_for(&db).exists());
        drop(keeper);
    }

    #[tokio::test]
    async fn a_failed_import_keeps_overlays_db_and_moves_no_row() {
        // A version row as an older engine wrote it, and a policy row that
        // the new table refuses. The policy table moves last.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let old = dir.path().join(FILE_NAME);
        let mut conn = rusqlite::Connection::open(&old).unwrap();
        conn.execute_batch(
            "CREATE TABLE harvest_agent_refine_policies (
                 kind TEXT NOT NULL, seq INTEGER NOT NULL, old_body BLOB,
                 new_body BLOB, actor_kind TEXT NOT NULL, actor TEXT NOT NULL,
                 changed_at_ms INTEGER NOT NULL, PRIMARY KEY (kind, seq));
             INSERT INTO harvest_agent_refine_policies
                 VALUES ('assistant', 1, NULL, NULL, 'auto', 'x', 0);",
        )
        .unwrap();
        drop(opened(&db, None).unwrap());
        conn = rusqlite::Connection::open(&old).unwrap();
        conn.execute(
            "INSERT INTO harvest_agent_overlays VALUES (?1, 1, x'7b7d', 'operator', 'mark', 0)",
            [ASSISTANT_KIND],
        )
        .unwrap();
        drop(conn);
        let tenant = dir.path().join("mark.db");
        let keeper = keeper(&tenant);
        let error = format!("{:#}", opened(&db, Some(&tenant)).unwrap_err());
        assert!(
            error.contains(FILE_NAME),
            "the error names the file: {error}"
        );
        assert!(
            error.contains("CHECK constraint failed"),
            "the copy ran and rolled back: {error}"
        );
        assert!(old.exists(), "the old file keeps its name");
        assert!(!dir.path().join(IMPORTED_FILE).exists());
        assert_eq!(rows(&tenant, "harvest_agent_overlays"), 0);
        drop(keeper);
    }

    #[test]
    fn the_import_names_every_table_of_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        drop(opened(&db, None).unwrap());
        let conn = rusqlite::Connection::open(path_for(&db)).unwrap();
        let mut statement = conn
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        let found: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let mut known: Vec<String> = TABLES.iter().map(|&table| table.to_owned()).collect();
        known.sort();
        assert_eq!(found, known, "an engine table is not in TABLES");
    }

    #[test]
    fn a_head_counts_only_for_this_move() {
        let pointer = |active, head| ExpectedPointer { active, head };
        // A move from v1 at head 4 to v2 logs head 5.
        let before = pointer(Some(1), Some(4));
        assert_eq!(own_head(before, 2, pointer(Some(2), Some(5))), Some(5));
        // The first move logs head 1.
        let fresh = pointer(None, None);
        assert_eq!(own_head(fresh, 1, pointer(Some(1), Some(1))), Some(1));
        // The active version again logs nothing, so the head stays.
        let active = pointer(Some(2), Some(5));
        assert_eq!(own_head(active, 2, active), Some(5));
        assert_eq!(own_head(fresh, 2, pointer(Some(2), None)), None);
        // Another process moves after this move: away, or away and back.
        assert_eq!(own_head(before, 2, pointer(Some(3), Some(6))), None);
        assert_eq!(own_head(before, 2, pointer(Some(2), Some(7))), None);
        assert_eq!(own_head(active, 2, pointer(Some(2), Some(7))), None);
        // A full counter has no next head.
        let full = pointer(Some(1), Some(u64::MAX));
        assert_eq!(own_head(full, 2, pointer(Some(2), Some(u64::MAX))), None);
    }

    #[test]
    fn the_evidence_keeps_the_last_messages() {
        let transcript: Vec<ChatMessage> = (0..5)
            .map(|n| ChatMessage::text(ChatRole::User, format!("message {n}")))
            .collect();
        let text = evidence(&transcript, 2).render().into_owned();
        assert_eq!(text, "[user]\nmessage 3\n\n[user]\nmessage 4");
    }

    #[test]
    fn the_evidence_keeps_each_part_whole() {
        let long = "x".repeat(100_000);
        let call = ChatMessage {
            role: ChatRole::Assistant,
            content: vec![
                ContentPart::ToolCall {
                    id: String::from("c"),
                    name: String::from("web_fetch"),
                    arguments: serde_json::json!({ "url": long }),
                },
                ContentPart::ToolResult {
                    tool_call_id: String::from("c"),
                    content: long.clone(),
                },
            ],
        };
        let text = evidence(&[call], 10).render().into_owned();
        assert!(text.contains("(calls web_fetch: "));
        assert!(text.contains(&format!("(result: {long})")));

        let big = "é".repeat(100_000);
        let many = vec![
            ChatMessage::text(ChatRole::User, "old"),
            ChatMessage::text(ChatRole::User, big),
        ];
        let text = evidence(&many, 10).render().into_owned();
        assert!(text.starts_with("[user]\nold"));
    }

    #[test]
    fn the_store_sits_next_to_the_database() {
        assert_eq!(
            path_for(Path::new("/var/lg/lg.db")),
            PathBuf::from("/var/lg/overlays.db")
        );
        assert_eq!(path_for(Path::new("lg.db")), PathBuf::from("overlays.db"));
    }

    #[test]
    fn the_parts_name_each_set_key() {
        let overlay: ProfileOverlay =
            serde_json::from_str(r#"{"system": "s", "max_steps": 3}"#).unwrap();
        assert_eq!(parts(&overlay), vec!["max_steps", "system"]);
        assert_eq!(parts(&ProfileOverlay::default()).len(), 0);
    }
}
