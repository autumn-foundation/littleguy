//! `lg serve`: the daemon that owns the database and the agent.
//!
//! The daemon is the single writer of one SQLite file. The runtime takes a
//! lock file next to the database, so a second daemon fails to open it. The
//! kernel drops the lock when the holder dies, so a crash strands nothing.
//!
//! One task owns the runtime. The socket and the chat channels, Discord and
//! Slack, hand each message to it over a channel, so ops run one at a time,
//! in arrival order.
//! A tick drives the assistant once a second, so a durable timer fires
//! without a message.
//!
//! A chat reply goes out once. The message id is the idempotency key of
//! its op, so a message that arrives twice runs once. The pairing store
//! keeps the last message whose reply went out. After a reconnect, the
//! daemon reads the history after that cursor, so a message sent while it
//! was down still gets its answer.
//!
//! A `run_code` call waits for a person ([`crate::approvals`]). While it
//! waits, the daemon takes no new op. It holds each new chat message and
//! runs it after the decision. `lg chat` gets a busy answer instead.

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use autumn_harvest_agent::{
    AgentHarness, AgentId, AgentModel, AgentOp, AgentProfile, Control, sqlite,
};
use autumn_harvest_sqlite::{ExecutionId, RunState, SqliteRuntime};
use jiff::Timestamp;
use littleguy_channels::{DmMessage, Service};
use littleguy_core::{
    ASSISTANT_KIND, ChannelId, ChannelRule, Config, Inbound, MessageId, PairingCode, Pending,
    PendingPairings, Route, Routing, SenderId, discord_sender, pairing::PAIRING_TTL_SECS,
    request_size, route, slack_sender,
};
use littleguy_stores::SqliteStores;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::Instrument as _;

use crate::approvals::Requester;
use crate::camel::Camel;
use crate::chats::{Approver, Chats};
use crate::local;
#[cfg(feature = "oauth")]
use crate::oauth::Connections;
use crate::pairs::{Entry, PairStore};
use crate::protocol::{
    PairEntry, Request, Response, Speaker, Turn, WorkspaceEntry, too_long, too_long_for,
};
use crate::wake::Wake;
pub use conversation::Conversation;

/// The channel id of the local socket.
pub const CLI_CHANNEL: &str = "cli";

/// `model` with the old tool results of each request masked, when the
/// build has the `masking` feature and the config does not turn it off
/// (ADR `old-tool-results-are-masked`). With compaction on, the mask also
/// moves inside a long op at the soft mark of the request cap `cap` (ADR
/// `the-window-of-the-model-bounds-the-op`).
#[cfg(feature = "masking")]
fn masked(model: Arc<dyn AgentModel>, config: &Config, cap: Option<u64>) -> Arc<dyn AgentModel> {
    let cap = cap.unwrap_or(littleguy_core::compaction::DEFAULT_REQUEST_CAP);
    let soft = compaction_of(config)
        .and_then(|section| section.soft_percent)
        .and_then(|percent| crate::masking::Soft::of(cap, percent));
    crate::masking::wrap(model, config.mask_over(), soft)
}

/// A build without the `masking` feature sends each result in full.
#[cfg(not(feature = "masking"))]
fn masked(model: Arc<dyn AgentModel>, _config: &Config, _cap: Option<u64>) -> Arc<dyn AgentModel> {
    model
}

/// The settings of compaction, when the build has the `compaction`
/// feature: the section, or its defaults with no section (ADR
/// `the-window-of-the-model-bounds-the-op`). `None` with `enabled = false`.
#[cfg(feature = "compaction")]
fn compaction_of(config: &Config) -> Option<littleguy_core::CompactionConfig> {
    config.compaction_settings()
}

/// A build without the `compaction` feature runs no compaction.
#[cfg(not(feature = "compaction"))]
const fn compaction_of(_config: &Config) -> Option<littleguy_core::CompactionConfig> {
    None
}

/// `model` with the head of the window moving in halves, when the build
/// has the `steady-window` feature and the config does not turn it off
/// (ADR `the-window-moves-in-halves`).
#[cfg(feature = "steady-window")]
fn steady(model: Arc<dyn AgentModel>, config: &Config) -> Arc<dyn AgentModel> {
    crate::steady_window::wrap(model, config.steady_window_on().then_some(config.window))
}

/// A build without the `steady-window` feature sends the whole window.
#[cfg(not(feature = "steady-window"))]
fn steady(model: Arc<dyn AgentModel>, _config: &Config) -> Arc<dyn AgentModel> {
    model
}

/// `model` with the first calls of a research wave behind one leader, when
/// the build has the `research` feature and `[research]` turns it on (ADR
/// `a-leader-warms-the-cache`). It wraps the provider of the main model
/// only, so its key is the prefix as sent. The batch model has no gate: a
/// batch call does not stream, and it waits for its batch anyway.
#[cfg(feature = "research")]
fn warmed(model: &Arc<dyn AgentModel>, config: &Config) -> Arc<dyn AgentModel> {
    let model = Arc::clone(model);
    match config.research.as_ref().and_then(crate::warm::wait_of) {
        Some(wait) => crate::warm::wrap(model, wait),
        None => model,
    }
}

/// A build without the `research` feature runs no research wave.
#[cfg(not(feature = "research"))]
fn warmed(model: &Arc<dyn AgentModel>, _config: &Config) -> Arc<dyn AgentModel> {
    Arc::clone(model)
}

/// `model` behind the lens of the catalog of `tools`, when the build has
/// the `catalog` feature (ADR `tools-behind-a-catalog`). With the catalog
/// off, the lens only restores a marked history.
#[cfg(feature = "catalog")]
fn lensed(model: Arc<dyn AgentModel>, tools: &crate::tools::Tools) -> Arc<dyn AgentModel> {
    crate::catalog::wrap(model, tools.catalog())
}

/// A build without the `catalog` feature sends each tool. It has no lens,
/// so it cannot restore a history that a build with the catalog marked.
#[cfg(not(feature = "catalog"))]
fn lensed(model: Arc<dyn AgentModel>, _tools: &crate::tools::Tools) -> Arc<dyn AgentModel> {
    model
}

/// `model` behind the skill lens, when the build has the `skill-catalog`
/// feature (ADR `skills-behind-a-catalog`). With `[skills] catalog` off, no
/// run offers `discover_skills`, so the lens hides no skill. It still says
/// that the request wins over a skill.
#[cfg(feature = "skill-catalog")]
fn skilled(model: Arc<dyn AgentModel>, config: &Config) -> Arc<dyn AgentModel> {
    crate::skill_catalog::wrap(model, &config.skills.catalog_keep)
}

/// A build without the `skill-catalog` feature lists each skill.
#[cfg(not(feature = "skill-catalog"))]
fn skilled(model: Arc<dyn AgentModel>, _config: &Config) -> Arc<dyn AgentModel> {
    model
}

/// `provider` under the wrappers that every model of the harness gets.
///
/// With a memory store, a chat carries the memory tool first. A tick shows
/// it too, so the two share the cache from byte 0. That wrapper sits next
/// to the provider, under every wrapper that reads the request (ADR
/// `a-tick-shows-the-chat-tools`). The profile stays out of the system
/// prompt, so a refine overlay cannot drop it (ADR 0066). The steady head
/// and the lens sit inside the mask and the recap, so the mask reads the
/// whole window and both see the real tool names (ADRs
/// `the-window-moves-in-halves` and `tools-behind-a-catalog`). The cap of
/// the window sits between the mask and the steady head, so a smaller
/// window binds the next call (ADR
/// `a-smaller-window-binds-the-next-call`). The skill
/// lens sits outside them all, so each wrapper and the provider see the
/// same system prompt for each set of skills that are not core (ADR
/// `skills-behind-a-catalog`).
fn stacked(
    provider: Arc<dyn AgentModel>,
    shows_memory: bool,
    config: &Config,
    tools: &crate::tools::Tools,
    cap: Option<u64>,
    plan_budget: u64,
) -> Arc<dyn AgentModel> {
    let provider = if shows_memory {
        crate::same_tools::wrap(provider)
    } else {
        provider
    };
    // It reads the request that the provider gets, under each wrapper that
    // hides an old result.
    #[cfg(feature = "house-rules")]
    let provider = crate::projects::house_rules::wrap(provider, tools.house_rules());
    let provider = planned(provider, config, plan_budget);
    let model = skilled(
        recapped(
            masked(
                // The cap sits outside the steady head, so that wrapper reads
                // the window as the engine trims it.
                crate::window_cap::wrap(
                    steady(
                        // The task skill filter reads the real tool names, so
                        // it sits outside the lens that turns a catalog call
                        // into `execute_tool`.
                        task_skilled(lensed(
                            ruled(crate::owner_profile::wrap(provider, &config.user)),
                            tools,
                        )),
                        config,
                    ),
                    config.window,
                ),
                config,
                cap,
            ),
            config,
        ),
        config,
    );
    if config.unattended_acts() {
        model
    } else {
        crate::ticks::refusals::wrap(model, tools.all())
    }
}

/// `provider` without the task skills of finished messages (ADR
/// `a-metaskill-writes-the-skill`). A task skill is for its own task, so a
/// later message never reads it. It wraps in each mode, so a switch back to
/// `shelf` drops the skills that the history still holds.
#[cfg(feature = "skills")]
fn task_skilled(provider: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    crate::task_skill::wrap(provider)
}

/// A build without skills writes no task skill.
#[cfg(not(feature = "skills"))]
const fn task_skilled(provider: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    provider
}

/// `provider` with the rule that a note of a failed call is a dated note
/// (ADR `a-failed-call-is-a-dated-note`). The rule goes before the memory
/// snapshot, so the system prompt or the pass prompt stays first.
#[cfg(feature = "stale-notes")]
fn ruled(provider: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    crate::stale_notes::wrap(provider)
}

/// `provider` as it is: this build has no rule of stale notes.
#[cfg(not(feature = "stale-notes"))]
const fn ruled(provider: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    provider
}

/// `model` with the plan of each op at the tail of its requests, when the
/// build has the `op-plan` feature and the plan is on (ADR
/// `the-harness-fits-the-model`). It wraps the provider itself, so each
/// other wrapper sees the history without the block. The blocks and the
/// save hint of one request take at most `budget` bytes, the room that
/// [`plan_room`] keeps.
#[cfg(feature = "op-plan")]
fn planned(model: Arc<dyn AgentModel>, config: &Config, budget: u64) -> Arc<dyn AgentModel> {
    match config.plan_settings() {
        Some(plan) => crate::op_plan::wrap(model, plan.ops, budget),
        None => model,
    }
}

/// A build without the `op-plan` feature shows no plan.
#[cfg(not(feature = "op-plan"))]
fn planned(model: Arc<dyn AgentModel>, _config: &Config, _budget: u64) -> Arc<dyn AgentModel> {
    model
}

/// The cap for the engine and the room for the plan blocks and the save
/// hint, from the cap `cap` of the model.
///
/// The blocks never enter the history, so the engine does not count them.
/// With the plan on, the engine gets a cap smaller by
/// [`littleguy_core::op_plan::budget`]: the block share and the room of the
/// save hint. So a request with its blocks and hint stays under the cap of
/// the model.
#[cfg(feature = "op-plan")]
fn plan_room(config: &Config, cap: Option<u64>) -> (Option<u64>, u64) {
    if config.plan_settings().is_none() {
        return (cap, 0);
    }
    let full = cap.unwrap_or(littleguy_core::compaction::DEFAULT_REQUEST_CAP);
    let budget = littleguy_core::op_plan::budget(full);
    (Some(full - budget), budget)
}

/// A build without the `op-plan` feature keeps no room for a plan.
#[cfg(not(feature = "op-plan"))]
const fn plan_room(_config: &Config, cap: Option<u64>) -> (Option<u64>, u64) {
    (cap, 0)
}

/// `model` with the recap of a context reset, when the build has the
/// `compaction` feature and compaction is on. The notes of a reset then
/// keep what failed (ADR `a-recap-keeps-what-failed`).
#[cfg(feature = "compaction")]
fn recapped(model: Arc<dyn AgentModel>, config: &Config) -> Arc<dyn AgentModel> {
    if compaction_of(config).is_some() {
        crate::recap::wrap(model)
    } else {
        model
    }
}

/// A build without the `compaction` feature has no reset to recap.
#[cfg(not(feature = "compaction"))]
fn recapped(model: Arc<dyn AgentModel>, _config: &Config) -> Arc<dyn AgentModel> {
    model
}

/// `model` with the facts of each consolidation pass keyed, when the build
/// has the `fact-overwrite` feature and the daemon keeps memory. A newer
/// fact then replaces the older one (ADR `a-newer-fact-replaces-the-older`).
#[cfg(feature = "fact-overwrite")]
fn keyed(
    model: Arc<dyn AgentModel>,
    config: &Config,
    stores: Option<&crate::memory::Stores>,
    notes: Option<Arc<dyn crate::memory::PassNote>>,
) -> Arc<dyn AgentModel> {
    match stores {
        Some(stores) => crate::facts::wrap_model(
            model,
            stores.store(),
            crate::memory::assistant_scope(config.owner.as_str()),
            autumn_harvest_agent::EpisodeSettings::default().facts_block,
            notes,
        ),
        None => model,
    }
}

/// The parts that hold a write from outside text apart, when the daemon
/// keeps memory (ADR `outside-text-is-held-apart`).
#[cfg(feature = "held-memory")]
fn held_parts(
    config: &Config,
    stores: &crate::memory::Stores,
    holds: &crate::guard::Holds,
) -> crate::memory::HeldParts {
    crate::held::Parts::new(
        stores.record(),
        Arc::clone(&holds.mark),
        config.memory.outside.unwrap_or_default(),
    )
}

/// A build without the feature adds each fact as it comes.
#[cfg(not(feature = "fact-overwrite"))]
fn keyed(
    model: Arc<dyn AgentModel>,
    _config: &Config,
    _stores: Option<&crate::memory::Stores>,
    _notes: Option<Arc<dyn crate::memory::PassNote>>,
) -> Arc<dyn AgentModel> {
    model
}

/// The sender id of `user` on `service`.
///
/// # Errors
///
/// Returns an error when `user` is not a user id of the service.
pub fn chat_sender(service: Service, user: &str) -> Result<SenderId> {
    Ok(match service {
        Service::Discord => discord_sender(user)?,
        Service::Slack => slack_sender(user)?,
    })
}

/// The message id of one chat message, the idempotency key of its op. A
/// Discord snowflake is unique on its own. A Slack `ts` is unique in its
/// channel only, so the channel goes in the key.
///
/// # Errors
///
/// Returns an error when the key is not a valid message id.
pub fn chat_message_id(service: Service, message: &DmMessage) -> Result<MessageId> {
    let key = match service {
        Service::Discord => format!("{service}:{}", message.id),
        Service::Slack => format!("{service}:{}:{}", message.channel_id, message.id),
    };
    Ok(MessageId::new(key)?)
}

/// The delivery cursor in a chat message id: the part after its last `:`.
fn cursor_of(message_id: &MessageId) -> String {
    message_id
        .as_str()
        .rsplit_once(':')
        .map(|(_, cursor)| cursor.to_owned())
        .unwrap_or_default()
}

/// How often the daemon drives the assistant without a message.
pub const TICK: Duration = Duration::from_secs(1);

/// The most that the engine timer may trail the armed wake while a hook
/// answer still names the kind of the armed wake: one minute. The engine
/// books its timer a moment after the arm, from its own clock.
const KIND_SLACK_MS: i64 = 60_000;

/// Whether the engine timer at `next_ms` is the wake armed at `armed_ms`:
/// at that time, or after it by at most [`KIND_SLACK_MS`].
const fn trails(armed_ms: i64, next_ms: i64) -> bool {
    let gap = next_ms.saturating_sub(armed_ms);
    0 <= gap && gap <= KIND_SLACK_MS
}

/// The sender id of a local user.
///
/// # Errors
///
/// Never in practice: the text is printable ASCII and short.
pub fn cli_sender(uid: u32) -> Result<SenderId> {
    Ok(SenderId::new(format!("uid:{uid}"))?)
}

/// The routing table of a daemon run by `owner_uid`.
///
/// The user who runs the daemon is the one allowed sender on the local
/// socket, which offers no pairing. Each chat service in `chats` allows the
/// senders of the config file and of the pairing store. Each camel route of
/// the config is an allowed sender of the camel channel.
///
/// # Errors
///
/// Returns an error when the owner name is not a valid agent name.
pub fn routing(
    config: &Config,
    owner_uid: u32,
    store: &PairStore,
    chats: &[Service],
) -> Result<Routing> {
    let cli = ChannelRule {
        enabled: true,
        pairing: false,
        allowed: std::iter::once(cli_sender(owner_uid)?).collect(),
    };
    let mut table = Routing::new(&config.owner)
        .with_context(|| format!("`{}` is not a valid agent name", config.owner))?
        .channel(ChannelId::new(CLI_CHANNEL)?, cli);
    for service in chats {
        let channel = ChannelId::new(service.name())?;
        let settings = chat_config(config, *service);
        let paired = store
            .entries()
            .filter(|e| e.paired && e.channel == channel)
            .map(|e| e.sender.clone());
        let rule = ChannelRule {
            enabled: true,
            pairing: settings.pairing,
            allowed: settings.allowed.iter().cloned().chain(paired).collect(),
        };
        table = table.channel(channel, rule);
    }
    #[cfg(feature = "camel")]
    if !config.camel.is_empty() {
        let rule = ChannelRule {
            enabled: true,
            pairing: false,
            allowed: crate::camel::senders(&config.camel)?.into_iter().collect(),
        };
        table = table.channel(ChannelId::new(crate::camel::CAMEL_CHANNEL)?, rule);
    }
    Ok(table)
}

/// Logs when `approver` is a user of a chat that is not in `services`.
fn warn_unreachable(config: &Config, services: &[Service]) {
    let off = |user: Option<&SenderId>| {
        user.is_some_and(|user| {
            !Service::split_sender(user.as_str())
                .is_some_and(|(service, _)| services.contains(&service))
        })
    };
    if off(config.approvals.approver.as_ref()) {
        tracing::warn!("approvals.approver is set, but its chat is off: decide with `lg approve`");
    }
    let beat = config.heartbeat.as_ref();
    if off(beat.and_then(|beat| beat.deliver.chat())) {
        tracing::warn!(
            "heartbeat.deliver names a chat that is off: its news stays in the web chat"
        );
    }
}

/// The config section of `service`.
const fn chat_config(config: &Config, service: Service) -> &littleguy_core::ChatConfig {
    match service {
        Service::Discord => &config.discord,
        Service::Slack => &config.slack,
    }
}

/// The held parts and the hook that reads each consolidation pass. A
/// write to memory from
/// outside text waits for the owner (ADR `outside-text-is-held-apart`).
fn notes_of(
    config: &Config,
    stores: Option<&crate::memory::Stores>,
    holds: &crate::guard::Holds,
) -> (
    Option<crate::memory::HeldParts>,
    Option<Arc<dyn crate::memory::PassNote>>,
) {
    #[cfg(feature = "held-memory")]
    let held = stores.map(|stores| held_parts(config, stores, holds));
    #[cfg(not(feature = "held-memory"))]
    let held: Option<crate::memory::HeldParts> = {
        let _ = (config, stores, holds);
        None
    };
    let notes = crate::memory::pass_notes(held.as_ref());
    (held, notes)
}

/// The databases that the harness of the assistant works on.
#[derive(Debug, Clone)]
pub struct Databases<'a> {
    /// The stores of the memory, and the database that the consolidation
    /// dispatcher reads. With none, the assistant keeps no notes.
    pub memory: Option<(crate::memory::Stores, &'a Path)>,
    /// The database of the runs, where an undo reads the history.
    pub runtime: &'a Path,
}

/// The harness of the assistant. With the memory of `databases`, the
/// assistant keeps notes and an episode log in that store. `delivery` keeps the engine notice of
/// each call that waits, and with a brief it sends the answer of each
/// heartbeat tick to the owner. The daemon arms each tick.
/// `tools` gives the assistant its tools, and a workspace when the file
/// tools are on. `guard` adds the `run_code` tool, the flow rules and the
/// approval gate. Each run that `holds` holds may only read (ADR 0054),
/// and a colleague gets only reads with no gate.
/// Unless `[compaction] enabled = false`, the assistant saves progress
/// notes near the request cap, and the engine resets its window (ADR 0043).
/// The cap follows the window of the model in `models` when the config
/// sets none (ADR `the-window-of-the-model-bounds-the-op`). With `[user] about`,
/// each model call starts with the profile of the owner (ADR 0066). With
/// a grant of `[permissions]`, a tick may act, and each run that `holds`
/// does not name as attended gets the tick rule (ADR
/// `one-permission-model`). A tool of `holds.tick_calls` runs on a tick up
/// to its cap (ADR `a-tick-calls-named-tools`).
#[must_use]
pub fn harness(
    config: &Config,
    models: &crate::batch::Models,
    databases: Databases<'_>,
    delivery: crate::notices::Notices,
    tools: crate::tools::Tools,
    guard: Option<crate::guard::Guard>,
    holds: crate::guard::Holds,
) -> AgentHarness {
    let Databases { memory, runtime } = databases;
    let mut profile = AgentProfile::new(ASSISTANT_KIND)
        .system(config.system.as_str())
        .window(config.window)
        // A tick with no cap of its own takes this one too. With no bound
        // in the config, an op runs until the model answers (ADR 0034).
        .max_steps(config.max_steps.unwrap_or(u32::MAX))
        // Each op ends its run, so a run holds the history of one op
        // (ADR 0035).
        .max_ops_per_run(runs::OPS_PER_RUN);
    // With no cap in the config, the cap follows the window of the model.
    // With no known window, the engine cap applies.
    let cap = config.request_cap(models.window.map(|window| window.tokens));
    // The plan blocks take a share of the cap that the engine does not see.
    let (cap, plan_budget) = plan_room(config, cap);
    profile.max_request_bytes = cap;
    // Near the request cap, the assistant saves its progress notes, and the
    // engine resets the window to the task and the notes (ADR 0043).
    // A small window leaves less room for the notes, so they shrink to fit
    // the cap that runs.
    let effective = cap.unwrap_or(littleguy_core::compaction::DEFAULT_REQUEST_CAP);
    let notes = compaction_of(config).and_then(|section| {
        let fitted = section.fitted(effective);
        if fitted.is_none() {
            tracing::warn!(
                cap = effective,
                "the request cap has no room for a save turn, so compaction is off"
            );
        }
        fitted
            .as_ref()
            .map(littleguy_core::CompactionConfig::context_reset)
    });
    let writes = config.unattended_acts();
    let keep_notes = notes.is_some();
    if let Some(reset) = notes {
        profile = profile.context_reset(reset);
    }
    // A clean-up tick writes the memory blocks (ADR `memory-makes-room`).
    // With no `[compaction]`, each other arm keeps the flag off.
    #[cfg(feature = "reflection")]
    let tidy = cleanup_on(config);
    #[cfg(not(feature = "reflection"))]
    let tidy = false;
    if keep_notes || writes || tidy {
        profile = tick_base(profile, keep_notes || tidy, writes);
    }
    // Each tool cuts its own result, by a setting of the owner such as
    // `fetch_max_chars`. The engine cuts no result again (ADR 0034).
    // A consolidation pass sees the current facts, and a newer fact
    // replaces the older (ADR `a-newer-fact-replaces-the-older`).
    let stores = memory.as_ref().map(|(stores, _)| stores);
    let (held, notes) = notes_of(config, stores, &holds);
    let stack = |model| stacked(model, memory.is_some(), config, &tools, cap, plan_budget);
    let mut harness = AgentHarness::new(keyed(
        stack(warmed(&models.main, config)),
        config,
        stores,
        notes.clone(),
    ))
    .tool_output_limit(usize::MAX);
    // The unattended calls run on the batch model or the tick model, when
    // the owner turns one on (ADR `unhurried-turns-go-by-batch`, ADR
    // `a-tick-runs-on-a-cheaper-model`). Each reads the profile of the
    // owner too.
    for (name, model) in models.named() {
        harness = harness.model_named(
            name,
            keyed(stack(Arc::clone(model)), config, stores, notes.clone()),
        );
    }
    let unattended = models.unattended();
    let waived = waived_tools(config, &tools);
    #[cfg(feature = "reflexes")]
    let book = tools.reflexes();
    let (mut harness, mut profile) = tools.apply(harness, profile);
    // The `sweep` tool reads many sources in read-only runs of their own
    // (ADR 0044).
    #[cfg(feature = "research")]
    if let Some(section) = &config.research {
        (harness, profile) = crate::research::apply(harness, profile, section);
    }
    let mut policy: Arc<dyn autumn_harvest_agent::ToolPolicy> =
        Arc::new(autumn_harvest_agent::AllowAll);
    // With no gate, no person can approve a call that a colleague asked
    // for, so such a call does not run (ADR `a-colleague-is-not-the-owner`).
    let refusing = guard.is_none().then_some(holds.colleague);
    if let Some(guard) = guard {
        (harness, profile, policy) = guard.apply(harness, profile);
    } else {
        #[cfg(feature = "council")]
        {
            harness = council_labels(harness, config);
        }
    }
    // A tick runs with actions, and this rule takes them away again, save
    // the workspace (ADR `a-tick-writes-its-workspace`).
    if writes {
        policy = Arc::new(
            crate::ticks::TickRuns::new(policy, Arc::clone(&holds.runs.attended), holds.tick_calls)
                .with_grants(holds.grants)
                .with_projects(holds.project_ticks)
                .with_preapproved(holds.preapproved),
        );
    }
    let outer = crate::guard::ReadOnlyRuns::new(policy, holds.runs.held)
        .noting(holds.runs.watched, holds.runs.goals)
        .in_turn(holds.runs.turn, writes)
        .refusing_after(refusing);
    // Each call that brings outside text marks the op before it runs, gate
    // or no gate. A memory write later in the op then waits.
    // A side thread takes the mark of the chat that opens it.
    let marks = held.is_some() || cfg!(feature = "subthreads");
    let policy: Arc<dyn autumn_harvest_agent::ToolPolicy> =
        Arc::new(outer.marking_if(marks, &holds.mark));
    // A reflex that names a skill learns whether the run loads it.
    #[cfg(feature = "reflexes")]
    let policy = crate::reflexes::Loads::wrap(policy, book);
    harness = harness.policy(policy);
    if let Some((stores, db)) = memory {
        harness = crate::memory::harness(harness, stores, db, held, &config.memory.timezone);
        profile = crate::memory::profile(profile, &config.memory, unattended);
    }
    if delivery.delivers_reports() {
        profile = profile.deliver();
    }
    if !delivery.is_empty() {
        harness = harness.delivery(Arc::new(delivery));
    }
    opted_in(harness, profile, config, runtime, waived)
}

/// The tools whose table cell the waivers of `config` lower.
#[cfg(feature = "reversibility")]
fn waived_tools(
    config: &Config,
    tools: &crate::tools::Tools,
) -> std::collections::BTreeMap<String, autumn_harvest_agent::ToolEffect> {
    reversibility::waived_tools(config, tools.all())
}

/// A build without reversibility waives nothing.
#[cfg(not(feature = "reversibility"))]
const fn waived_tools(
    _config: &Config,
    _tools: &crate::tools::Tools,
) -> std::collections::BTreeMap<String, autumn_harvest_agent::ToolEffect> {
    std::collections::BTreeMap::new()
}

/// `harness` with the flow rules that the council needs, in a build with no
/// guard. The council reads the taint of a run, and only flow rules record
/// it. No tool can complete a rule that asks, or the guard would be on, so
/// the rules only keep the labels (ADR 0027).
#[cfg(feature = "council")]
fn council_labels(harness: AgentHarness, config: &Config) -> AgentHarness {
    if config.council.is_some() {
        let flow = config.flow.rules();
        if !flow.is_empty() {
            return harness.flow_rules(flow);
        }
    }
    harness
}

/// `harness` with the assistant of `profile`, in the reversibility mode of
/// `config`.
///
/// Under `shadow`, the profile opts in and the ceiling of the worker allows
/// it, so the engine records the class of each call and counts what
/// `enforce` would do (ADR `write-reversibility-in-shadow`). Under
/// `enforce`, the gate acts too (ADR `the-owner-undoes-a-step`). The
/// harness then reads the history in `runtime` for an undo. In both modes
/// the profile waives the cell of each tool of `waived`, so `shadow`
/// counts the asks that `enforce` makes. With no section or `off`, the
/// profile stays as it was, so an op records no new patch marker.
#[cfg(feature = "reversibility")]
fn opted_in(
    harness: AgentHarness,
    mut profile: AgentProfile,
    config: &Config,
    runtime: &Path,
    waived: std::collections::BTreeMap<String, autumn_harvest_agent::ToolEffect>,
) -> AgentHarness {
    use autumn_harvest_agent::reversibility::RevMode;
    use littleguy_core::ReversibilityMode;

    let (mode, harness) = match reversibility::mode_of(config) {
        ReversibilityMode::Off => return harness.agent(profile),
        ReversibilityMode::Shadow => (RevMode::Shadow, harness),
        ReversibilityMode::Enforce => {
            let source = Arc::new(sqlite::Sources::open(runtime));
            (RevMode::Enforce, harness.undo_source(source))
        }
    };
    profile.waivers.extend(reversibility::waivers(waived));
    match harness.clone().reversibility_ceiling(mode) {
        Ok(raised) => {
            profile.reversibility = Some(mode);
            raised.agent(profile)
        }
        // The engine refuses only a mode of a newer release, never `Shadow`
        // or `Enforce`. So this arm keeps the assistant as it was.
        Err(error) => {
            tracing::warn!(%error, "the engine refused the ceiling, so reversibility is off");
            harness.agent(profile)
        }
    }
}

/// A build without reversibility adds the assistant as it is. A config
/// with the section fails the start ([`crate::features::check`]).
#[cfg(not(feature = "reversibility"))]
fn opted_in(
    harness: AgentHarness,
    profile: AgentProfile,
    _config: &Config,
    _runtime: &Path,
    _waived: std::collections::BTreeMap<String, autumn_harvest_agent::ToolEffect>,
) -> AgentHarness {
    harness.agent(profile)
}

/// `profile` with a heartbeat that carries the flags of a tick: `notes`
/// lets a tick write memory, for its progress notes (ADR 0043) and for a
/// clean-up (ADR `memory-makes-room`), and `actions` lets it change its
/// workspace (ADR `a-tick-writes-its-workspace`). Each arm sets its own
/// flags ([`crate::wake::Wake::set_keep_notes`]). With no `[compaction]`,
/// only the arm of a clean-up writes the blocks.
///
/// The engine gives a tick a context reset only when the tick may write
/// memory. A `Control::SetHeartbeat` keeps a flag only when the profile
/// heartbeat sets it too (`AgentHeartbeat::narrowed`). The daemon arms each
/// tick with such a control ([`crate::wake::heartbeat`]). So this heartbeat
/// exists to carry the flags.
///
/// `actions` lifts the read-only rule of the engine for a tick. The engine
/// then saves the workspace after a tick. It also lets every tool run, so
/// [`crate::ticks::TickRuns`] refuses each tool that a tick may not call.
/// Never set `actions` without that policy.
///
/// The engine also books this heartbeat itself until the first control
/// arrives. A daemon with no brief and no heartbeat may never send one. So
/// the interval is the largest that the engine takes. The booking then
/// saturates past the last instant of any timer, and it never fires. Do not
/// shorten it: a shorter interval runs a tick with the default prompt of
/// the engine.
///
/// The interval does not stretch a control. `narrowed` takes the profile
/// interval only as a floor, clamped to 60 seconds.
fn tick_base(profile: AgentProfile, notes: bool, actions: bool) -> AgentProfile {
    let mut beat = autumn_harvest_agent::AgentHeartbeat::every(Duration::from_secs(1));
    beat.every_secs = u64::MAX;
    // autumn-harvest-agent 0.11 has no builder for this flag.
    beat.allow_memory_writes = notes;
    beat.allow_actions = actions;
    profile.heartbeat(beat)
}

/// The reflexes `rules` and the ones of the build, with the numbers of `stores`
/// (ADR `a-reflex-answers-a-move`).
#[cfg(feature = "reflexes")]
fn reflex_list(
    rules: &[littleguy_core::reflex_rules::Reflex],
    stores: Option<&SqliteStores>,
) -> Result<Response> {
    reflexes::list(rules, stores)
}

/// A build without reflexes has no list.
#[cfg(not(feature = "reflexes"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with reflexes reads the stores, which can fail"
)]
fn reflex_list(_config: &Config, _stores: Option<&SqliteStores>) -> Result<Response> {
    Ok(Response::Off {
        message: crate::features::missing("the reflexes", "reflexes"),
    })
}

/// The answer to a request that decides nothing yet: its text, or why it
/// did not go through.
fn noted(answer: Result<String, String>) -> Response {
    match answer {
        Ok(text) => Response::Noted { text },
        Err(message) => Response::Error { message },
    }
}

/// The most bytes of one workspace file that a request shows.
pub const MAX_SHOWN_BYTES: usize = 256 * 1024;

/// The notes of the assistant in `stores`, for the owner (ADR 0029).
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(feature = "notes")]
fn notes_listing(config: &Config, stores: Option<&SqliteStores>) -> Result<Response> {
    let Some(stores) = stores.filter(|_| config.tools.files && config.memory.enabled) else {
        return Ok(Response::Off {
            message: String::from(
                "notes are off: they need `files = true` under [tools] and memory on",
            ),
        });
    };
    let notes = stores
        .notes()?
        .into_iter()
        .map(|note| crate::protocol::NoteEntry {
            name: note.name,
            text: note.text,
            updated_ms: note.updated_ms,
        })
        .collect();
    Ok(Response::Notes { notes })
}

/// A build without notes: the listing is off.
/// The SQL profile of this process (ADR sql-profiling). The profile is
/// memory of the process, not a store, so any thread reads it.
fn sql_profile() -> Response {
    Response::SqlProfile {
        profile: Box::new(littleguy_stores::sql_profile::global().snapshot()),
    }
}

#[cfg(not(feature = "notes"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the notes build reads the store, and the callers handle both the same way"
)]
fn notes_listing(_config: &Config, _stores: Option<&SqliteStores>) -> Result<Response> {
    Ok(Response::Off {
        message: crate::features::missing("notes", "notes"),
    })
}

/// The most entries that left a block that the owner reads at once.
#[cfg(feature = "memory-cleanup")]
pub const MEMORY_LEFT_SHOWN: usize = 200;

/// The entries that left a memory block, newest first, for the owner (ADR
/// `memory-makes-room`).
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(feature = "memory-cleanup")]
fn memory_left(config: &Config, stores: Option<&SqliteStores>) -> Result<Response> {
    let Some(stores) = stores.filter(|_| config.memory.enabled) else {
        return Ok(Response::Off {
            message: String::from("the memory is off: turn it on under [memory]"),
        });
    };
    let entries = stores
        .memory_left(MEMORY_LEFT_SHOWN)?
        .into_iter()
        .map(|left| crate::protocol::LeftEntry {
            block: left.block,
            entry: left.entry,
            labels: left.labels,
            replaced_by: left.replaced_by,
            at_ms: left.at_ms,
        })
        .collect();
    Ok(Response::MemoryLeft { entries })
}

/// A build without the clean-up keeps no record.
#[cfg(not(feature = "memory-cleanup"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with the clean-up reads the store"
)]
fn memory_left(_config: &Config, _stores: Option<&SqliteStores>) -> Result<Response> {
    Ok(Response::Off {
        message: crate::features::missing("the record of memory entries", "memory-cleanup"),
    })
}

/// The text of a workspace file, when it is UTF-8 and at most
/// [`MAX_SHOWN_BYTES`].
fn shown_text(data: &[u8]) -> Option<String> {
    if data.len() > MAX_SHOWN_BYTES {
        return None;
    }
    std::str::from_utf8(data).ok().map(str::to_owned)
}

/// What a person in a chat can do about an op that used its tool rounds.
/// `lg run` has no chat, so it puts its own words there (issue #578).
pub const GO_ON: &str = ". Ask me to go on";

/// Why an op stopped before its answer, in words for the owner.
fn stopped_early(stop: autumn_harvest_agent::AgentStop) -> String {
    use autumn_harvest_agent::AgentStop;
    match stop {
        AgentStop::StepsExhausted => {
            format!("I used every tool round that one message gets{GO_ON}")
        }
        AgentStop::TokensExhausted | AgentStop::BudgetExceeded => {
            String::from("I ran out of my token budget")
        }
        // With compaction on, a reset makes room first. So this stop means
        // that compaction is off, or that no reset frees enough room.
        AgentStop::TranscriptFull => String::from(
            "the conversation got too long, and I could not make room for it. \
             Check that compaction is on, or start a new conversation",
        ),
        AgentStop::LoopDetected => String::from("I kept making the same tool calls"),
        AgentStop::OutputCapped => String::from("my answer hit the output limit"),
        AgentStop::ReplyTooLarge => String::from("my answer was too large to send"),
        AgentStop::Interrupted => String::from("the op was interrupted"),
        other => format!("the op stopped early ({other:?})"),
    }
}

/// The chat services that run: Discord with `discord`, Slack with `slack`.
fn chat_services(discord: bool, slack: bool) -> Vec<Service> {
    [(Service::Discord, discord), (Service::Slack, slack)]
        .into_iter()
        .filter_map(|(service, on)| on.then_some(service))
        .collect()
}

/// Whether a person wrote `inbound`. A camel route is no person.
#[cfg(feature = "followups")]
#[cfg_attr(
    not(feature = "camel"),
    expect(
        clippy::missing_const_for_fn,
        reason = "with the camel feature, the check reads the channel at run time"
    )
)]
fn from_person(inbound: &Inbound) -> bool {
    #[cfg(feature = "camel")]
    return inbound.channel.as_str() != crate::camel::CAMEL_CHANNEL;
    #[cfg(not(feature = "camel"))]
    {
        let _ = inbound;
        true
    }
}

/// The answer to a person, from how the op stopped and its last text. An
/// op that stopped early says why, also when it wrote some text first. An
/// op with no text at all is no answer, never an empty reply.
fn answer_of(stop: Option<autumn_harvest_agent::AgentStop>, text: &str) -> Response {
    use autumn_harvest_agent::AgentStop;
    let text = text.trim();
    match stop {
        None | Some(AgentStop::Completed) if !text.is_empty() => Response::Reply {
            text: text.to_owned(),
            usage: None,
        },
        None | Some(AgentStop::Completed) => Response::NoAnswer {
            reason: String::from("the op ended without an answer"),
        },
        Some(stop) if text.is_empty() => Response::NoAnswer {
            reason: stopped_early(stop),
        },
        Some(stop) => Response::Reply {
            text: format!("{text}\n\n(I stopped early: {}.)", stopped_early(stop)),
            usage: None,
        },
    }
}

/// `response` with `usage`, when it is a reply.
fn with_usage(response: Response, usage: Option<crate::protocol::Usage>) -> Response {
    match response {
        Response::Reply { text, .. } => Response::Reply { text, usage },
        other => other,
    }
}

/// The run id of segment `segment` of the assistant, as the engine names
/// it.
fn run_id(state: &autumn_harvest_agent::AgentState, segment: u64) -> String {
    format!("{}:s{segment}", state.incarnation)
}

/// Keeps the research of `transcript` through the store of `kit`.
#[cfg(feature = "aletheia")]
fn keep_research(kit: &reload::Kit, transcript: &[autumn_harvest_agent::ChatMessage]) {
    if kit.config.memory.enabled
        && let Some(aletheia) = &kit.aletheia
    {
        // The support pass of the findings (ADR `a-finding-quotes-its-source`)
        // runs with `[research] support`, on the judge model.
        #[cfg(feature = "research")]
        let judge = kit
            .config
            .research
            .as_ref()
            .filter(|research| research.support)
            .map(|_| Arc::clone(&kit.judge));
        #[cfg(not(feature = "research"))]
        let judge = None;
        crate::harvest::keep(aletheia, kit.config.owner.as_str(), transcript, judge);
    }
}

/// The part of an answer that an op wrote before a bound ended it, for
/// `lg run` (issue #577). `before` and `after` are the states of the
/// assistant around one message.
///
/// The engine gives such an op no answer when its last turn asks for a
/// tool. So the part is the last text that the model wrote beside a tool
/// round that ran. The turn that met the bound is not in the transcript:
/// its text can claim work that never ran.
///
/// It is `None` unless that one op ran and did not fail. A failed op keeps
/// the stop and the transcript of the op before it. After an interrupt or a
/// full transcript, the last round is only in part done, so its text is no
/// part of an answer either.
pub fn part_of_answer(
    before: Option<&autumn_harvest_agent::AgentState>,
    after: &autumn_harvest_agent::AgentState,
) -> Option<Response> {
    use autumn_harvest_agent::{AgentStop, ChatRole};
    let stop = after.last_stop.filter(|stop| {
        matches!(
            stop,
            AgentStop::StepsExhausted
                | AgentStop::TokensExhausted
                | AgentStop::BudgetExceeded
                | AgentStop::OutputCapped
                | AgentStop::ReplyTooLarge
                | AgentStop::LoopDetected
        )
    })?;
    let ran_alone = before.map_or_else(
        || after.segments == 1 && after.failures == 0,
        |before| {
            before.incarnation == after.incarnation
                && after.segments == before.segments + 1
                && after.failures == before.failures
        },
    );
    if !ran_alone {
        return None;
    }
    let start = after
        .transcript
        .iter()
        .rposition(crate::engine_note::opens_turn)?;
    let text = after.transcript[start + 1..]
        .iter()
        .rev()
        .filter(|message| message.role == ChatRole::Assistant)
        .map(message_text)
        .find(|text| !text.is_empty())?;
    Some(answer_of(Some(stop), &text))
}

/// The answer to the person who asked `asked`, from the transcript: the
/// last text of the assistant after the newest message with that text, and
/// before the next message of anyone. A tick prompt is such a message, so a
/// tick answer never counts. The note of an undo is not one.
fn answer_in(transcript: &[autumn_harvest_agent::ChatMessage], asked: &str) -> Response {
    use autumn_harvest_agent::ChatRole;
    let asked = asked.trim();
    let answer = transcript
        .iter()
        .rposition(|message| message.role == ChatRole::User && message_text(message) == asked)
        .and_then(|start| {
            transcript[start + 1..]
                .iter()
                .take_while(|message| !crate::engine_note::opens_turn(message))
                .filter(|message| message.role == ChatRole::Assistant)
                .map(message_text)
                .filter(|text| !text.is_empty())
                .last()
        });
    answer.map_or_else(
        || Response::NoAnswer {
            reason: String::from("the op ended without an answer"),
        },
        |text| Response::Reply { text, usage: None },
    )
}

/// The text parts of `message`, trimmed, with a blank line between them. A
/// clock line at the head of a part is not what anyone wrote, so it goes
/// (ADR 0065).
fn message_text(message: &autumn_harvest_agent::ChatMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            autumn_harvest_agent::ContentPart::Text(text)
                if message.role == autumn_harvest_agent::ChatRole::Assistant =>
            {
                Some(text.trim())
            }
            autumn_harvest_agent::ContentPart::Text(text) => {
                Some(crate::clock::unstamped(text.trim()).trim())
            }
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What the tick that just ended did: the newest run of `traces` that no
/// person started. When it is the last segment, `state` holds its answer,
/// also from a model that does not stream.
#[cfg(feature = "self-debug")]
fn tick_trace(
    traces: &crate::trace::Traces,
    state: Option<&autumn_harvest_agent::AgentState>,
) -> Option<crate::trace::TickTrace> {
    let mut trace = traces.take_unprompted()?;
    let Some(state) = state else {
        return Some(trace);
    };
    if state.segments > 0
        && run_id(state, state.segments - 1) == trace.run_id
        && let Some(answer) = state.last_answer.as_deref()
    {
        trace.answer = crate::trace::one_line(answer);
    }
    trace.refused = refused_in_tick(&state.transcript);
    Some(trace)
}

/// The tools whose calls the harness refused in the newest tick of
/// `transcript`, in order. A refused call never reaches its tool, so no
/// trace holds it. The transcript holds both the call and the refusal.
#[cfg(feature = "self-debug")]
fn refused_in_tick(transcript: &[autumn_harvest_agent::ChatMessage]) -> Vec<String> {
    use autumn_harvest_agent::{ChatRole, ContentPart};
    let asked = transcript.iter().rposition(|message| {
        message.role == ChatRole::User && crate::wake::is_tick(&message_text(message))
    });
    let parts = asked.map_or(&[][..], |asked| &transcript[asked + 1..]);
    let parts = parts
        .iter()
        .take_while(|message| !crate::engine_note::opens_turn(message))
        .flat_map(|message| &message.content);
    // A provider can use a call id again in a later turn, so each result
    // takes the newest call of its id.
    let mut names = std::collections::HashMap::new();
    let mut refused = Vec::new();
    for part in parts {
        match part {
            ContentPart::ToolCall { id, name, .. } => {
                names.insert(id.as_str(), name.as_str());
            }
            ContentPart::ToolResult {
                tool_call_id,
                content,
            } if is_refusal(content) => {
                if let Some(name) = names.get(tool_call_id.as_str()) {
                    refused.push((*name).to_owned());
                }
            }
            ContentPart::ToolResult { .. } | ContentPart::Text(_) => {}
        }
    }
    refused
}

/// Whether `content` is the result of a call that did not run, because a
/// policy or a reviewer refused it or no approval came. The engine gives
/// the outcome as text only, so its fixed first words tell.
#[cfg(feature = "self-debug")]
fn is_refusal(content: &str) -> bool {
    const REFUSALS: [&str; 3] = [
        "denied by policy: ",
        "denied: ",
        "a reviewer rejected this call: ",
    ];
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|result| {
            let error = result.get("error")?.as_str()?;
            Some(REFUSALS.iter().any(|refusal| error.starts_with(refusal)))
        })
        .unwrap_or(false)
}

/// What a tick that ran did: its tool calls, the calls that the harness
/// refused, and its answer.
#[cfg(feature = "self-debug")]
fn ran_with(trace: &crate::trace::TickTrace) -> String {
    let called = (!trace.tools.is_empty()).then(|| format!("called {}", trace.tools.join(", ")));
    let refused =
        (!trace.refused.is_empty()).then(|| format!("was refused {}", trace.refused.join(", ")));
    let tools = match (called, refused) {
        (Some(called), Some(refused)) => format!("{called}; {refused}"),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => String::from("no tool calls"),
    };
    let answer = if trace.answer.trim() == "HEARTBEAT_OK" {
        String::from("nothing to tell (HEARTBEAT_OK)")
    } else if trace.answer.is_empty() {
        String::from("no answer")
    } else {
        format!("answered: {}", trace.answer)
    };
    format!("ran; {tools}; {answer}")
}

/// The no-change verdicts that the tick of `trace` kept and did not take
/// back, in the words of its row (ADR `no-change-is-a-pass`).
#[cfg(all(feature = "self-debug", feature = "projects"))]
fn tick_concluded(
    stores: &SqliteStores,
    trace: Option<&crate::trace::TickTrace>,
) -> Option<String> {
    trace.and_then(|trace| match stores.verdicts_of_run(&trace.run_id) {
        Ok(verdicts) => crate::projects::no_change::concluded(&verdicts),
        Err(error) => {
            tracing::warn!(%error, "the verdicts of a tick did not read");
            None
        }
    })
}

/// A build with no projects keeps no verdicts.
#[cfg(all(feature = "self-debug", not(feature = "projects")))]
const fn tick_concluded(
    _stores: &SqliteStores,
    _trace: Option<&crate::trace::TickTrace>,
) -> Option<String> {
    None
}

/// Why the precheck skips a tick of `kind`, or `None` for a kind whose
/// verdict it does not keep.
#[cfg(all(
    feature = "self-debug",
    any(feature = "heartbeat", feature = "followups")
))]
const fn skip_reason(kind: crate::wake::Kind) -> Option<&'static str> {
    match kind {
        #[cfg(feature = "heartbeat")]
        crate::wake::Kind::Heartbeat => Some("no goal due and no idea open"),
        #[cfg(feature = "followups")]
        crate::wake::Kind::Followup => Some("no booked wake is due"),
        crate::wake::Kind::Brief => None,
        #[cfg(feature = "reflection")]
        crate::wake::Kind::Reflection => None,
    }
}

/// How a tick went, in a few words. `skipped` says why the precheck skipped
/// it ([`skip_reason`]), `finished` counts the booked wakes it ended, and
/// `trace` says what it did: its tool calls and its answer (ADR 0028).
/// `concluded` names the no-change verdicts of the tick, as a success (ADR
/// `no-change-is-a-pass`).
#[cfg(feature = "self-debug")]
fn tick_outcome(
    skipped: Option<&str>,
    finished: usize,
    trace: Option<&crate::trace::TickTrace>,
    concluded: Option<&str>,
) -> String {
    let mut ran = skipped.map_or_else(
        || trace.map_or_else(|| String::from("ran"), ran_with),
        |why| format!("skipped by the precheck: {why}; no model call"),
    );
    if let Some(concluded) = concluded {
        ran = format!("{ran}; {concluded}");
    }
    match finished {
        0 => ran,
        1 => format!("{ran}; ended 1 booked wake"),
        n => format!("{ran}; ended {n} booked wakes"),
    }
}

/// Writes the row of the tick of `wake`, its due time and its kind, that
/// the daemon saw end at `now`. [`tick_outcome`] names the other values.
///
/// # Errors
///
/// Returns an error when the store cannot write.
#[cfg(feature = "self-debug")]
fn log_tick(
    stores: &SqliteStores,
    wake: (Timestamp, crate::wake::Kind),
    now: Timestamp,
    skipped: Option<&str>,
    finished: usize,
    trace: Option<&crate::trace::TickTrace>,
) -> Result<()> {
    let (due, kind) = wake;
    let concluded = tick_concluded(stores, trace);
    stores.record_tick(&littleguy_stores::tick_log::Tick {
        kind: kind.label().to_owned(),
        due_ms: due.as_millisecond(),
        seen_ms: now.as_millisecond(),
        outcome: tick_outcome(skipped, finished, trace, concluded.as_deref()),
    })?;
    Ok(())
}

/// The time of the first pending wake in `stores`.
#[cfg(feature = "followups")]
fn next_wake(stores: &SqliteStores) -> Result<Option<Timestamp>> {
    Ok(stores
        .pending_wakes()?
        .first()
        .and_then(|wake| crate::stamp::from_millis(wake.at_ms)))
}

/// A clean-up of the blocks that need room (ADR `memory-makes-room`).
#[cfg(feature = "reflection")]
#[derive(Debug, Clone)]
struct Room {
    /// Its key in `sent_reports`.
    key: String,
    /// The key of the same blocks with no refused pass, when they need
    /// room with none.
    bare: Option<String>,
    /// The section inside a reflection prompt.
    inside: String,
    /// The prompt of a clean-up with no reflection.
    alone: String,
}

/// The reflection that the daemon planned last. It waits while its pass is
/// pending, so a new plan or a reload keeps it until its tick runs.
#[cfg(feature = "reflection")]
#[derive(Debug, Clone)]
struct Planned {
    /// The pass that the reflection names.
    pass: String,
    /// The prompt of the tick.
    prompt: String,
    /// The clean-up in the tick, if any.
    room: Option<Room>,
    /// The key of each pass that the tick covers. The daemon marks them
    /// once the tick ran, so an error or a restart before it loses none
    /// (ADR `a-reflection-is-not-lost`).
    keys: Vec<String>,
    /// Whether it reflects on a pass. A clean-up alone does not.
    reflects: bool,
}

/// The consolidation passes that no reflection covered yet.
#[cfg(feature = "reflection")]
#[derive(Debug, Default)]
struct Unseen {
    /// What each pass did, newest first.
    passes: Vec<crate::reflection::Pass>,
    /// The key of each pass, in the same order.
    keys: Vec<String>,
}

/// Whether one of `passes` sent a fact or an edit.
#[cfg(feature = "reflection")]
fn learned(passes: &[crate::reflection::Pass]) -> bool {
    passes
        .iter()
        .any(|pass| !(pass.facts.is_empty() && pass.edits.is_empty()))
}

/// The longest runs behind `passes` in the transcript of `state` (ADR
/// `a-reflection-sees-the-long-runs`). A state that does not read gives
/// none, so the reflection still goes out.
#[cfg(feature = "reflection")]
fn runs_behind(
    passes: &[crate::reflection::Pass],
    state: autumn_harvest_sqlite::SqliteResult<Option<autumn_harvest_agent::AgentState>>,
) -> Vec<crate::reflection::LongRun> {
    match state {
        Ok(state) => state.map_or_else(Vec::new, |state| {
            crate::reflection::long_runs(passes, &state.transcript)
        }),
        Err(error) => {
            tracing::warn!(%error, "the transcript does not read, so the reflection lists no runs");
            Vec::new()
        }
    }
}

/// Marks each key of `keys` in `stores`.
#[cfg(feature = "reflection")]
fn mark_all(stores: &SqliteStores, keys: &[String]) -> Result<()> {
    for key in keys {
        stores.mark_sent(key)?;
    }
    Ok(())
}

/// Whether a tick keeps its progress notes: compaction is on (ADR 0043).
#[cfg_attr(
    not(feature = "compaction"),
    expect(
        clippy::missing_const_for_fn,
        reason = "the build with compaction reads the config at run time"
    )
)]
fn keeps_notes(config: &Config) -> bool {
    compaction_of(config).is_some()
}

/// Whether `config` turns the clean-up of a full block on.
#[cfg(feature = "reflection")]
const fn cleanup_on(config: &Config) -> bool {
    cfg!(feature = "memory-cleanup") && config.memory.enabled && config.memory.cleanup
}

/// How often the daemon looks for consolidation passes to reflect on.
#[cfg(feature = "reflection")]
const PASS_LOOK_EVERY: jiff::SignedDuration = jiff::SignedDuration::from_mins(1);

/// How far back the daemon looks for a pass. A pass from before stays
/// without a reflection.
#[cfg(feature = "reflection")]
const PASS_LOOK_BACK: jiff::SignedDuration = jiff::SignedDuration::from_hours(24 * 2);

/// The seconds since the Unix epoch.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A fresh pairing code from the operating system's randomness.
fn fresh_code() -> PairingCode {
    let mut bytes = [0_u8; 5];
    if getrandom::fill(&mut bytes).is_err() {
        // No randomness: mix the clock in, so codes still differ. The owner
        // still approves each one, so a weak code admits no one alone.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        bytes.copy_from_slice(&nanos.to_le_bytes()[..5]);
    }
    PairingCode::from_random(bytes)
}

/// The text that a stranger gets for `code`.
#[must_use]
pub fn pairing_text(code: Option<&str>) -> String {
    let minutes = PAIRING_TTL_SECS / 60;
    code.map_or_else(
        || String::from("littleguy cannot pair anyone right now. Try again in a few minutes."),
        |code| {
            format!(
                "Hi! littleguy does not know you yet. Ask its owner to run `lg pair {code}` \
                 in the next {minutes} minutes."
            )
        },
    )
}

/// One reply for a chat channel to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// The DM channel.
    pub channel_id: String,
    /// The text.
    pub text: String,
    /// The sender, when the reply moves its delivery cursor.
    pub track: Option<SenderId>,
    /// The message that this reply answers.
    pub message_id: String,
}

impl Outgoing {
    /// The key of this reply on `service`. The same message that comes again
    /// gives the same key.
    fn key(&self, service: Service) -> String {
        format!("reply:{service}:{}:{}", self.channel_id, self.message_id)
    }
}

/// One cursor to read the missed history from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    /// The DM channel.
    pub channel_id: String,
    /// The last message whose reply went out.
    pub after: String,
}

/// What [`Daemon::open_with`] adds to a config: the parts that need async
/// work or a test seam.
#[derive(Debug, Default)]
pub struct Extras {
    /// The runtime of the `run_code` tool.
    pub sandbox: Option<crate::sandbox::Runtime>,
    /// The host toolchains that the sandbox runtimes got at start. A
    /// reload compares them with the host (issue #268).
    pub toolchains: crate::sandbox::ToolchainWatch,
    /// The sandbox of the saved scripts (ADR 0046).
    #[cfg(feature = "scripts")]
    pub scripts: Option<Arc<autumn_harvest::sandbox::SandboxRuntime>>,
    /// The sandbox of the background jobs (ADR `background-jobs`).
    #[cfg(feature = "jobs")]
    pub jobs: Option<Arc<autumn_harvest::sandbox::SandboxRuntime>>,
    /// The tools of the MCP servers.
    pub mcp: Vec<Arc<dyn autumn_harvest_agent::Tool>>,
    /// The Google API of the owner, for the `[google]` tools.
    #[cfg(feature = "google")]
    pub google: Option<Arc<dyn littleguy_tools::google::GoogleApi>>,
    /// The API of the providers, for the `[api]` tools.
    #[cfg(feature = "api")]
    pub api: Option<crate::tools::ApiLink>,
    /// The connected accounts of the owner, for the git calls of
    /// `[projects]`.
    #[cfg(feature = "projects")]
    pub accounts: Option<Arc<dyn crate::projects::login::Accounts>>,
    /// What the camel routes share with the tools: the producers of the
    /// tool routes, and the `san-mateo:` steps (ADR 0055).
    #[cfg(feature = "camel")]
    pub camel: crate::camel::Links,
    /// The Slack channel takes messages.
    pub slack: bool,
    /// The durable tenant database, which holds the stores instead of
    /// `memory.db` (ADR 0017, ADR `durability`).
    pub tenant: Option<std::path::PathBuf>,
    /// The durable runtime database. `None` keeps the runtime in `db` (ADR
    /// 0048).
    pub runtime: Option<std::path::PathBuf>,
    /// The model of the reviewer of `approve = "auto"`. `None` takes the
    /// model of the assistant (ADR 0037).
    #[cfg(feature = "auto-approve")]
    pub reviewer: Option<Arc<dyn AgentModel>>,
    /// The model of the support judge of research findings, from
    /// `[research] judge`. `None` takes the model of the assistant (ADR
    /// `a-finding-quotes-its-source`).
    #[cfg(all(feature = "research", feature = "aletheia"))]
    pub judge: Option<Arc<dyn AgentModel>>,
    /// The model of the vet of skill drafts, from `[skills.vet] model`.
    /// `None` takes the model of the assistant (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[cfg(feature = "skills")]
    pub vet: Option<Arc<dyn AgentModel>>,
    /// The model that writes task skills. `None` takes the model of the
    /// assistant (ADR `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    pub writer: Option<Arc<dyn AgentModel>>,
    /// Whether each message op gets a task skill, with no gate to ask:
    /// `lg run --task-skill`, as an eval trial of the metaskill runs.
    #[cfg(feature = "skills")]
    pub task_always: bool,
    /// The model of the council. `None` takes the model of the assistant
    /// (ADR 0057).
    #[cfg(feature = "council")]
    pub council: Option<Arc<dyn AgentModel>>,
    /// The plan of the batch model of the unattended calls, when `[model]
    /// batch` turns it on (ADR `unhurried-turns-go-by-batch`).
    pub batch: Option<crate::batch::Plan>,
    /// The cheaper model of the unattended calls, from `[model]
    /// tick_name`. `None` takes the model of the assistant (ADR
    /// `a-tick-runs-on-a-cheaper-model`).
    #[cfg(feature = "tick-model")]
    pub tick: Option<Arc<dyn AgentModel>>,
    /// The secrets by variable name: the sealed house keys, then the
    /// environment (ADR 0040).
    pub keys: Arc<crate::house_keys::HouseKeys>,
    /// The window of the main model, when it is known (ADR
    /// `the-window-of-the-model-bounds-the-op`). It sets the request cap
    /// when the config sets none.
    pub window: Option<crate::window::Window>,
    /// The AletheiaDB store of the memory, opened at start (ADR 0047).
    /// `None` keeps the memory in the SQLite stores.
    #[cfg(feature = "aletheia")]
    pub aletheia: Option<Arc<littleguy_stores::aletheia::AletheiaStores>>,
    /// Why the AletheiaDB store did not open, when it did not. The daemon
    /// then serves with the memory off, and leaves the directory as it is
    /// (ADR `a-memory-that-does-not-open`).
    #[cfg(feature = "aletheia")]
    pub memory_down: Option<String>,
    /// The place of a side thread. `None` opens the main chat (ADR
    /// `a-littleguy-has-side-threads`).
    #[cfg(feature = "subthreads")]
    pub seat: Option<crate::subthreads::Seat>,
    /// The durable copies of the runtime files of the side threads.
    #[cfg(feature = "subthreads")]
    pub thread_files: Option<Arc<dyn crate::subthreads::Files>>,
    /// Whether this daemon runs side threads for its main chat. Then the
    /// main chat gets the tools that open and follow them.
    #[cfg(feature = "subthreads")]
    pub hosts_threads: bool,
    /// Builds the model that a side thread asks for (ADR
    /// `a-thread-picks-its-model`). With `None`, no thread picks one.
    #[cfg(feature = "subthreads")]
    pub thread_models: Option<Arc<dyn crate::subthreads::Models>>,
}

#[cfg(all(feature = "projects", feature = "subthreads"))]
impl Extras {
    /// How the git calls of `config` sign in.
    fn logins(
        &self,
        config: &littleguy_core::ProjectsConfig,
    ) -> Result<crate::projects::login::Logins, String> {
        crate::projects::login::Logins::of(config, |var| self.keys.get(var), self.accounts.as_ref())
    }
}

/// The marker that a runtime leaves at `db` when it moves into the
/// durability root. It holds the new path. A daemon without durability
/// refuses to start on `db`, so it never starts an empty runtime there.
#[must_use]
pub fn moved_marker(db: &Path) -> std::path::PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(".moved");
    std::path::PathBuf::from(name)
}

enum WorkspaceCheck {
    Complete,
    AfterApproval,
}

/// Opens the runtime: `runtime`, or `db` when it is `None`. It makes the
/// folders of both first. A durable runtime ships, so it opens with its
/// checkpoint off.
fn open_runtime(
    db: &Path,
    runtime: Option<std::path::PathBuf>,
) -> Result<(std::path::PathBuf, SqliteRuntime)> {
    let replicated = runtime.is_some();
    let marker = moved_marker(db);
    if runtime.is_none() && marker.exists() {
        let moved = std::fs::read_to_string(&marker).unwrap_or_default();
        bail!(
            "the runtime of {} moved to {} (ADR 0048): start lg serve with its [durability]",
            db.display(),
            moved.trim()
        );
    }
    let runtime = runtime.unwrap_or_else(|| db.to_path_buf());
    // Only the owner reads the turns, as on the socket.
    for file in [db, runtime.as_path()] {
        if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
            crate::paths::private_folder(parent)?;
        }
    }
    crate::paths::private_database(&runtime)?;
    // The open of the engine reads each finished task without this index
    // (ADR `a-start-reads-no-finished-task`).
    match littleguy_stores::runtime_start::index_running_tasks(&runtime) {
        Ok(true) => tracing::info!("the runtime file has an index of its running tasks now"),
        Ok(false) => {}
        // The engine opens the file without the index too, only slower.
        Err(error) => tracing::warn!(%error, "the running tasks got no index"),
    }
    // A durable runtime ships, so its replicator is its one checkpointer
    // (ADR 0053).
    let rt = if replicated {
        SqliteRuntime::open_replicated(&runtime)
    } else {
        SqliteRuntime::open(&runtime)
    }
    .with_context(|| format!("opening {}", runtime.display()))?;
    Ok((runtime, rt))
}

/// Work that waits until the daemon listens: see
/// [`Daemon::with_after_start`].
type AfterStart = Box<dyn FnOnce() -> Result<()> + Send + Sync>;

/// The daemon state: the runtime, the routing table and the pairings.
pub struct Daemon {
    /// The work that waits until the daemon listens.
    after_start: Option<AfterStart>,
    rt: SqliteRuntime,
    routing: Routing,
    owner_uid: u32,
    config_allowed: BTreeSet<SenderId>,
    pending: PendingPairings,
    store: PairStore,
    #[cfg(feature = "oauth")]
    connections: Option<Connections>,
    /// The plan of the brief and the heartbeat.
    wake: Option<Wake>,
    /// Whether the engine timer may still tick for a plan that went away.
    /// The next arm checks once.
    disarm: bool,
    /// When the daemon last looked for consolidation passes to reflect on.
    #[cfg(feature = "reflection")]
    passes_seen: Option<Timestamp>,
    /// The reflection that the daemon planned last.
    #[cfg(feature = "reflection")]
    planned: Option<Planned>,
    /// The skills folder of a config with no `[skills] dir`.
    #[cfg(feature = "skills")]
    skills_default: Option<std::path::PathBuf>,
    /// The skills folder at the last sync. `None` syncs at the next tick.
    #[cfg(feature = "skills")]
    skills_stamp: Option<Vec<(std::path::PathBuf, std::time::SystemTime, u64)>>,
    /// What the reflexes of the skills were read from: whether the skills
    /// load, and the folder then.
    #[cfg(all(feature = "skills", feature = "reflexes"))]
    reflexes_stamp: Option<(bool, crate::skills::Stamp)>,
    /// The skills folder at the last note that it loads nothing, because
    /// the config has no `[refine]` section.
    #[cfg(feature = "skills")]
    skills_unused: Vec<(std::path::PathBuf, std::time::SystemTime, u64)>,
    /// Why the last sync did not reach the overlay, or `None`. The skills
    /// listing shows it to the owner.
    #[cfg(feature = "skills")]
    skills_sync_failure: Option<String>,
    /// The link to the eval task of skill drafts (ADR
    /// `a-skill-proves-its-gain`). Only `lg serve` sets it.
    #[cfg(feature = "skills")]
    skill_evals: Option<crate::skill_evals::Link>,
    /// The text of the config file that the last reload accepted. The
    /// eval trials read it, with the restart sections of the start.
    #[cfg(feature = "skills")]
    config_text: Option<String>,
    chats: Arc<Chats>,
    clock: Clock,
    /// The store of the calls that wait, when a call can wait.
    approvals: Option<Arc<SqliteStores>>,
    /// The chat user who decides, such as `slack:U1`.
    approver: Approver,
    /// The request that the assistant waits on.
    waiting: Option<i64>,
    /// The recipient-specific notice checked on the latest drive.
    #[cfg(feature = "thread-notices")]
    checked_notice: Option<String>,
    /// At startup an approval hid the first workspace head until commit.
    workspace_check: WorkspaceCheck,
    /// Where the assistant stood before the op of the last request that
    /// waited. It tells the answer of that op from the answer of a tick or
    /// of another person.
    waited: Option<whose::Waited>,
    /// The words of the message whose op is in flight, for the reviewer of
    /// `approve = "auto"`. The state holds an op only once it ends.
    op_words: Option<String>,
    /// How the op of the last message stopped. `None` when it failed, waits
    /// or never ran: then the state still names the stop of an earlier op.
    op_stop: Option<autumn_harvest_agent::AgentStop>,
    /// The chat messages that arrived while a request waited.
    held: VecDeque<(Service, DmMessage)>,
    /// Whether the relay brought a message while a request waited. zerg
    /// keeps such a message, and lg tells it when the wait ends.
    #[cfg(feature = "chat-relay")]
    relay_held: bool,
    /// The sign-in links of the web pages, once they serve.
    logins: Option<crate::web::Logins>,
    /// The overlay store and the proposer, with a `[refine]` section.
    #[cfg(feature = "refine")]
    refine: Option<Arc<crate::refine::Refine>>,
    /// What a reload of the config needs, and the config that runs.
    kit: Box<reload::Kit>,
    /// The readers of the answers that the model writes now.
    live: Arc<live::Live>,
    /// Whether the engine must read the profile of the assistant again
    /// before the next op (ADR 0035).
    reload_due: bool,
    /// The profile of the assistant of a side thread, as this daemon gives
    /// it to the engine (ADR `a-thread-keeps-the-profile-it-read`). The
    /// main chat has none here.
    #[cfg(feature = "subthreads")]
    thread_profile: Option<subthreads::Profile>,
    /// The config of the profile that the engine read last, when a reload
    /// changed the config after that read.
    profile_read: Option<Box<Config>>,
    /// The profile reloads that this daemon sent, for their idempotency
    /// keys.
    reloads: u64,
    /// When the last purge of the ended runs finished.
    purged_at: Option<Timestamp>,
    /// When the held memory writes last expired (ADR
    /// `outside-text-is-held-apart`).
    held_expired_at: Option<Timestamp>,
    /// The conflict check that runs beside the loop, and the time of the
    /// newest fact of the backlog that it started for (ADR
    /// `a-fact-ends-what-it-makes-false`).
    #[cfg(feature = "fact-conflicts")]
    conflict_check: Option<(tokio::task::JoinHandle<()>, i64)>,
    /// When the tick last looked at the backlog of the conflict check.
    #[cfg(feature = "fact-conflicts")]
    conflicts_seen: Option<Timestamp>,
    /// The reads that answer beside the loop.
    reads: Arc<Reads>,
    /// The disk report and the build sweep, once the loop starts it (ADR
    /// `old-builds-leave-the-disk`).
    #[cfg(feature = "disk")]
    disk: Option<Arc<crate::disk::sweep::Disk>>,
    /// The reader of the committed state of the assistant. It keeps what
    /// it read, so a read walks only the newer events.
    state_reader: Arc<littleguy_stores::runtime_state::StateReader<Conversation>>,
    /// The reads of the past conversations and the ledger that the owner
    /// starts. They keep one connection (ADR
    /// `the-owner-reads-keep-a-connection`).
    owner_reads: Arc<littleguy_stores::runtime_reads::RuntimeReads>,
    /// Who drives the rest of an op that has not ended when its first
    /// drive returns.
    finish: one_shot::Finish,
    /// The memory upkeep of `lg run`, which stops with the daemon.
    #[cfg(feature = "aletheia")]
    catch_up: Option<one_shot::CatchUp>,
    /// The commit count of the runtime database (ADR
    /// `a-quiet-tick-replays-nothing`).
    commits: littleguy_stores::runtime_state::Commits,
    /// The wait that the last idle drive ended in, while no connection
    /// committed since.
    quiet: Option<Quiet>,
    /// The runs that the last idle check listed. No commit means no run
    /// started or ended, so the next check reuses them.
    listed: Option<Listed>,
    /// The last wake read of the runtime, while no connection committed
    /// since and it has not fallen due (ADR
    /// `a-quiet-tick-reads-its-wake-once`). A lock holds it, so the view,
    /// which has a shared borrow, keeps it too.
    woke: std::sync::Mutex<Option<KeptWake>>,
    /// How many idle ticks drove the assistant. A test seam.
    #[cfg(test)]
    idle_drives: u64,
    /// How many idle checks listed the runs. A test seam.
    #[cfg(test)]
    idle_lists: u64,
    /// How many times the daemon read the wake of the runtime. A test seam.
    #[cfg(test)]
    wake_reads: std::sync::atomic::AtomicU64,
}

/// The wall clock of the daemon. Tests set one clock for the daemon and its
/// runtime.
type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

impl std::fmt::Debug for Daemon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Daemon")
            .field("assistant", self.routing.assistant())
            .finish_non_exhaustive()
    }
}

/// The readers of the runtime database close before the runtime. A
/// connection that cannot write cannot checkpoint the WAL, so the runtime
/// must be the last connection to close. Then the stop removes the WAL,
/// and a later move of the file finds none (ADR 0048). `drop` runs before
/// the fields drop, so the runtime field closes after this.
impl Drop for Daemon {
    fn drop(&mut self) {
        self.state_reader.close();
        self.owner_reads.close();
        self.commits.close();
        // The fleet must close the tenant database last. A task that still
        // holds the stores then opens its own connection for each call.
        if let Some(stores) = &self.kit.stores {
            stores.close_kept();
        }
    }
}

impl Daemon {
    /// Opens the database at `db` and registers the assistant. With
    /// `discord`, the Discord channel takes messages. Slack stays off. It starts no MCP
    /// server. A test seam: `lg serve` calls [`Self::open_with`].
    ///
    /// # Errors
    ///
    /// Returns an error when another daemon holds the database, the database
    /// or the pairing store does not open, or the owner name is not a valid
    /// agent name.
    #[cfg(test)]
    pub fn open(
        db: &Path,
        config: &Config,
        model: Arc<dyn AgentModel>,
        owner_uid: u32,
        discord: bool,
    ) -> Result<Self> {
        let toolchains = crate::sandbox::ToolchainWatch::start(config.sandbox.as_ref());
        let sandbox = config
            .sandbox
            .as_ref()
            .map(|section| crate::sandbox::runtime(section, &config.secret_vars(), &toolchains))
            .transpose()?;
        let extras = Extras {
            sandbox,
            #[cfg(feature = "scripts")]
            scripts: crate::scripts::runtime(config, &toolchains)?,
            #[cfg(feature = "jobs")]
            jobs: crate::jobs::runtime(config, &toolchains)?,
            toolchains,
            ..Extras::default()
        };
        Self::open_with(db, config, model, owner_uid, discord, extras)
    }

    /// [`Self::open`] with `extras`: the sandbox runtime, the MCP tools, the
    /// Google API and Slack. The sandbox runtime counts only with a
    /// `[sandbox]` section.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    #[expect(
        clippy::too_many_lines,
        reason = "the kit takes one field a line, most behind its own feature"
    )]
    pub fn open_with(
        db: &Path,
        config: &Config,
        model: Arc<dyn AgentModel>,
        owner_uid: u32,
        discord: bool,
        extras: Extras,
    ) -> Result<Self> {
        let (runtime, mut rt) = open_runtime(db, extras.runtime.clone())?;
        #[cfg(feature = "tick-model")]
        let batching = crate::batch::Batching::new(extras.batch).with_tick(extras.tick);
        #[cfg(not(feature = "tick-model"))]
        let batching = crate::batch::Batching::new(extras.batch);
        let services = chat_services(discord, extras.slack);
        let live = Arc::new(live::Live::default());
        #[cfg(feature = "subthreads")]
        let seat = extras.seat;
        // A side thread asks through the chat clients of the main chat.
        #[cfg(feature = "thread-notices")]
        let chats = seat
            .as_ref()
            .map(|seat| Arc::clone(&seat.chats))
            .unwrap_or_default();
        #[cfg(feature = "thread-notices")]
        let shared = seat.as_ref().map(|seat| seat.approver.clone());
        #[cfg(not(feature = "thread-notices"))]
        let (chats, shared) = (Arc::new(Chats::default()), None);
        let mut kit = reload::Kit {
            #[cfg(all(feature = "catalog", feature = "aletheia"))]
            tool_mirror: crate::mirror::ToolMirror::default(),
            db: db.to_path_buf(),
            runtime,
            // A side model defaults to the model of the assistant.
            #[cfg(feature = "auto-approve")]
            reviewer: extras.reviewer.unwrap_or_else(|| Arc::clone(&model)),
            #[cfg(feature = "council")]
            council_model: extras.council.unwrap_or_else(|| Arc::clone(&model)),
            #[cfg(all(feature = "research", feature = "aletheia"))]
            judge: extras.judge.unwrap_or_else(|| Arc::clone(&model)),
            #[cfg(feature = "skills")]
            vet: extras.vet.unwrap_or_else(|| Arc::clone(&model)),
            #[cfg(feature = "skills")]
            writer_model: extras.writer.unwrap_or_else(|| Arc::clone(&model)),
            #[cfg(feature = "skills")]
            task_writer: None,
            #[cfg(feature = "skills")]
            task_block: None,
            #[cfg(feature = "skills")]
            task_always: extras.task_always,
            #[cfg(feature = "skills")]
            task_op: None,
            model,
            batching,
            sandbox: extras.sandbox,
            toolchains: extras.toolchains,
            mcp: extras.mcp,
            #[cfg(feature = "google")]
            google: extras.google,
            #[cfg(feature = "api")]
            api: extras.api,
            #[cfg(feature = "projects")]
            accounts: extras.accounts,
            #[cfg(feature = "camel")]
            camel: extras.camel,
            #[cfg(feature = "patches")]
            patches: None,
            home: None,
            #[cfg(feature = "projects")]
            projects_base: None,
            #[cfg(feature = "projects")]
            projects_dir: crate::projects::Dir::default(),
            #[cfg(feature = "mutants")]
            projects: None,
            #[cfg(feature = "project-sprite")]
            sprite_projects: None,
            #[cfg(all(feature = "mutants", feature = "subthreads"))]
            mutants: seat
                .as_ref()
                .map(|seat| crate::mutants::Link::beside(seat.mutants.clone()))
                .unwrap_or_default(),
            #[cfg(all(feature = "mutants", not(feature = "subthreads")))]
            mutants: crate::mutants::Link::default(),
            #[cfg(feature = "scripts")]
            scripts_runtime: extras.scripts,
            #[cfg(feature = "scripts")]
            scripts: None,
            #[cfg(feature = "scripts")]
            scripts_dir: crate::scripts::Dir::default(),
            #[cfg(feature = "scripts")]
            scripts_default: None,
            #[cfg(feature = "jobs")]
            jobs_runtime: extras.jobs,
            #[cfg(feature = "jobs")]
            #[cfg(feature = "subthreads")]
            jobs: seat.as_ref().and_then(|seat| seat.jobs.clone()),
            #[cfg(all(feature = "jobs", not(feature = "subthreads")))]
            jobs: None,
            tenant: extras.tenant,
            keys: extras.keys,
            window: extras.window,
            #[cfg(feature = "aletheia")]
            aletheia: extras.aletheia,
            #[cfg(feature = "aletheia")]
            memory_down: extras.memory_down,
            services,
            #[cfg(feature = "subthreads")]
            stores: seat.as_ref().map(|seat| Arc::clone(&seat.stores)),
            #[cfg(not(feature = "subthreads"))]
            stores: None,
            config: config.clone(),
            file: None,
            default_owner: None,
            folder: None,
            watch_every: reload::WATCH_EVERY,
            live: Arc::clone(&live),
            armed_kind: Arc::default(),
            workspace_hold: Arc::default(),
            #[cfg(all(feature = "followups", feature = "subthreads"))]
            wake_links: seat
                .as_ref()
                .map(|seat| seat.wake_links.clone())
                .unwrap_or_default(),
            #[cfg(all(feature = "followups", not(feature = "subthreads")))]
            wake_links: crate::plans::WakeLinks::default(),
            #[cfg(feature = "followups")]
            tick_time: Arc::default(),
            #[cfg(any(feature = "heartbeat", feature = "followups"))]
            verdict: Arc::default(),
            #[cfg(feature = "reflection")]
            pending_pass: Arc::default(),
            #[cfg(feature = "skills")]
            skills_dir: crate::plans::SkillsDir::default(),
            #[cfg(feature = "session-cases")]
            read_tools: std::collections::BTreeSet::new(),
            #[cfg(feature = "gate")]
            gate: None,
            #[cfg(feature = "gate")]
            gate_tools: Vec::new(),
            #[cfg(feature = "gate")]
            gate_print: None,
            #[cfg(feature = "gate")]
            gate_line: None,
            #[cfg(feature = "gate")]
            gate_waiting: None,
            #[cfg(feature = "gate")]
            work_gate: Arc::default(),
            untrusted: Arc::default(),
            #[cfg(all(feature = "subthreads", feature = "projects"))]
            holds: seat
                .as_ref()
                .map(|seat| Arc::clone(&seat.holds))
                .unwrap_or_default(),
            #[cfg(feature = "subthreads")]
            thread_files: extras.thread_files,
            #[cfg(feature = "subthreads")]
            thread_models: extras.thread_models,
            #[cfg(feature = "subthreads")]
            thread_host: extras.hosts_threads.then(Default::default),
            #[cfg(feature = "subthreads")]
            seat,
            #[cfg(test)]
            tools: Vec::new(),
            presence: crate::ticks::Presence::default(),
            #[cfg(feature = "self-debug")]
            boot: crate::config_view::Boot::this_process().clone(),
        };
        // The main chat keeps the reply routes and the nightly memory pass.
        #[cfg(feature = "camel")]
        if !kit.is_seated() {
            replies::hold_again(&mut kit, config)?;
        }
        let built = kit.assemble(config, &chats)?;
        #[cfg(feature = "subthreads")]
        let thread_profile = subthreads::profile_of(&kit, &built.harness);
        sqlite::register(&mut rt, Arc::new(built.harness));
        if !kit.is_seated() {
            crate::memory::schedule(&mut rt, &config.memory)?;
        }
        // The runtime lock is held now, so this daemon is the store's one
        // writer. With durability, `lg serve` also holds the lock of the home.
        let store = PairStore::open(crate::pairs::path_for(db))?;
        let waiting = first_open(built.approvals.as_deref())?;
        // The runs live in the runtime file, which is the home file unless
        // a durable runtime lives apart.
        let commits = littleguy_stores::runtime_state::Commits::new(&kit.runtime);
        let owner_reads = Arc::new(littleguy_stores::runtime_reads::RuntimeReads::new(
            &kit.runtime,
        ));
        Ok(Self {
            after_start: None,
            routing: routing(config, owner_uid, &store, &kit.services)?,
            rt,
            owner_uid,
            config_allowed: reload::config_allowed(config),
            pending: PendingPairings::default(),
            store,
            #[cfg(feature = "oauth")]
            connections: None,
            wake: built.wake,
            disarm: true,
            #[cfg(feature = "reflection")]
            passes_seen: None,
            #[cfg(feature = "reflection")]
            planned: None,
            #[cfg(feature = "skills")]
            skills_default: None,
            #[cfg(feature = "skills")]
            skill_evals: None,
            #[cfg(feature = "skills")]
            config_text: None,
            #[cfg(feature = "skills")]
            skills_stamp: None,
            #[cfg(all(feature = "skills", feature = "reflexes"))]
            reflexes_stamp: None,
            #[cfg(feature = "skills")]
            skills_unused: Vec::new(),
            #[cfg(feature = "skills")]
            skills_sync_failure: None,
            chats,
            clock: Arc::new(Timestamp::now),
            approvals: built.approvals,
            approver: shared.unwrap_or_else(|| Approver::new(built.approver)),
            waiting,
            #[cfg(feature = "thread-notices")]
            checked_notice: None,
            workspace_check: WorkspaceCheck::Complete,
            op_words: None,
            op_stop: None,
            waited: None,
            held: VecDeque::new(),
            #[cfg(feature = "chat-relay")]
            relay_held: false,
            logins: None,
            #[cfg(feature = "refine")]
            refine: built.refine,
            kit: Box::new(kit),
            live,
            // A run from before this start holds an old profile.
            reload_due: true,
            #[cfg(feature = "subthreads")]
            thread_profile,
            profile_read: None,
            reloads: 0,
            purged_at: None,
            held_expired_at: None,
            #[cfg(feature = "fact-conflicts")]
            conflict_check: None,
            #[cfg(feature = "fact-conflicts")]
            conflicts_seen: None,
            reads: Arc::default(),
            #[cfg(feature = "disk")]
            disk: None,
            state_reader: Arc::default(),
            owner_reads,
            finish: one_shot::Finish::Ticker,
            #[cfg(feature = "aletheia")]
            catch_up: None,
            commits,
            quiet: None,
            listed: None,
            woke: std::sync::Mutex::new(None),
            #[cfg(test)]
            idle_drives: 0,
            #[cfg(test)]
            idle_lists: 0,
            #[cfg(test)]
            wake_reads: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Sets the clock of the daemon and of its runtime. A test seam.
    #[cfg(all(
        test,
        any(
            feature = "discord",
            feature = "sandbox",
            feature = "clock",
            feature = "reflection"
        )
    ))]
    fn with_clock(mut self, clock: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        let clock: Clock = Arc::new(clock);
        let runtime = Arc::clone(&clock);
        self.rt.set_clock(move || runtime());
        self.clock = clock;
        self
    }

    /// Keeps OAuth connections with `connections`.
    #[cfg(feature = "oauth")]
    #[must_use]
    pub fn with_connections(mut self, connections: Connections) -> Self {
        self.connections = Some(connections);
        self
    }

    /// Hands out sign-in links of the web pages with `logins`.
    #[must_use]
    pub fn with_logins(mut self, logins: crate::web::Logins) -> Self {
        self.logins = Some(logins);
        self
    }

    /// The reads that answer beside the loop. A [`Handle`] with them
    /// answers a read while a run holds the loop.
    #[must_use]
    pub fn reads(&self) -> Arc<Reads> {
        Arc::clone(&self.reads)
    }

    /// What a read needs, as the daemon has it now.
    fn view(&self) -> reads::View {
        let next_wake_ms = self.next_wake_ms();
        reads::View {
            owner_uid: self.owner_uid,
            next_wake_kind: self.next_wake_kind(next_wake_ms),
            next_wake_ms,
            next_answer_ms: self.next_answer_ms(),
            #[cfg(feature = "ahead")]
            armed_beat_ms: self.armed_beat_ms(),
            waiting_kinds: self.waiting_kinds(),
            config: Arc::new(self.kit.config.clone()),
            stores: self.kit.stores.clone(),
            approvals: self.approvals.clone(),
            db: self.kit.db.clone(),
            workspace_codecs: self.kit.keys.workspace_codecs(),
            runtime: Arc::clone(&self.owner_reads),
            state_reader: Arc::clone(&self.state_reader),
            assistant: self.assistant().clone(),
            live: Arc::clone(&self.live),
            pairs: self.pairs(),
            #[cfg(feature = "refine")]
            refine: self.refine.clone(),
            #[cfg(feature = "reflexes")]
            reflex_rules: self.kit.reflex_rules(),
            #[cfg(feature = "skills")]
            skills_dir: self.skills_dir(),
            #[cfg(feature = "skills")]
            skills_sync_failure: self.skills_sync_failure.clone(),
            #[cfg(feature = "skills")]
            vet: Arc::clone(&self.kit.vet),
            #[cfg(feature = "oauth")]
            connections: self.connections.as_ref().map(Connections::lister),
            #[cfg(feature = "patches")]
            patches: self.kit.patches.clone(),
            #[cfg(feature = "scripts")]
            scripts: self.kit.scripts.clone(),
            #[cfg(feature = "aletheia")]
            recaller: self.kit.recaller(),
            #[cfg(feature = "aletheia")]
            memory: self.kit.aletheia.clone(),
            #[cfg(feature = "aletheia")]
            memory_down: self.kit.memory_down.clone(),
            #[cfg(feature = "disk")]
            disk: self.disk.clone(),
        }
    }

    /// The settings of the build sweep for the config now.
    #[cfg(feature = "disk")]
    fn disk_settings(&self) -> crate::disk::sweep::Settings {
        let base = self.config_dir().map_or_else(
            || std::path::PathBuf::from("."),
            std::path::Path::to_path_buf,
        );
        #[cfg(feature = "projects")]
        let projects = self
            .kit
            .config
            .projects
            .is_some()
            .then(|| self.kit.projects_dir.get());
        #[cfg(not(feature = "projects"))]
        let projects = None;
        disk::settings(&self.kit.config, &base, projects, &self.kit.db)
    }

    /// Starts the build sweep beside the loop (ADR
    /// `old-builds-leave-the-disk`).
    #[cfg(feature = "disk")]
    fn start_disk(&mut self, tasks: &mut Vec<tokio::task::JoinHandle<()>>) {
        let disk = crate::disk::sweep::Disk::new(self.disk_settings());
        self.disk = Some(Arc::clone(&disk));
        tasks.push(tokio::spawn(disk.run_forever()));
        // The view of the reads gains the sweep.
        self.publish();
    }

    /// Publishes what a read needs now, for the reads beside the loop.
    fn publish(&self) {
        // A reload or a move of the checkouts reaches the next pass.
        #[cfg(feature = "disk")]
        if let Some(disk) = &self.disk {
            disk.configure(self.disk_settings());
        }
        self.reads.publish(self.view());
        // A turn that waits for a decision keeps its projects.
        #[cfg(all(feature = "subthreads", feature = "projects"))]
        if self.waiting.is_none() {
            self.kit.holds.release(self.kit.seat_number());
        }
        #[cfg(feature = "subthreads")]
        if let Some(threads) = self.reads.threads() {
            threads.refresh(self.seed());
        }
    }

    /// Runs `work` as soon as the daemon listens, and before its first job.
    /// Heavy disk work waits there, so it does not hold up the start (ADR
    /// `a-start-leaves-the-disk-to-itself`). An error of `work` ends the
    /// daemon. A daemon that never listens drops `work`.
    #[cfg(feature = "durability")]
    #[must_use]
    pub fn with_after_start(
        mut self,
        work: impl FnOnce() -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.after_start = Some(Box::new(work));
        self
    }

    /// Logs that the daemon listens, and runs the work that waited for it.
    fn listens(&mut self) -> Result<()> {
        tracing::info!(assistant = %self.assistant(), "littleguy is listening");
        self.after_start.take().map_or(Ok(()), |work| work())
    }

    /// The readers of live answers. A [`Handle`] with them streams a chat.
    #[must_use]
    pub fn live(&self) -> Arc<live::Live> {
        Arc::clone(&self.live)
    }

    /// The agent that the owner talks to.
    #[must_use]
    pub const fn assistant(&self) -> &AgentId {
        self.routing.assistant()
    }

    /// The mapper of the camel routes of `config`. It checks each message
    /// against the routing table of this daemon.
    #[cfg(feature = "camel")]
    #[must_use]
    pub fn camel_mapper(&self, config: &Config) -> crate::camel::Mapper {
        crate::camel::Mapper {
            assistant: self.routing.assistant().clone(),
            routing: self.routing.clone(),
            routes: config.camel.clone(),
            links: self.kit.camel.clone(),
            #[cfg(feature = "clock")]
            zone: config
                .clock_on()
                .then(|| crate::clock::zone(&config.memory.timezone)),
        }
    }

    /// Writes one camel batch into the runtime, then drives the assistant,
    /// so it answers at once.
    #[cfg(feature = "camel")]
    async fn camel(&mut self, apply: crate::camel::Apply) {
        let applied = apply.batch.apply(&mut self.rt);
        let senders = crate::camel::taken(&applied, apply.senders);
        // The writes are durable now, so the camel task may ack them.
        let _ = apply.reply.send(applied);
        // Camel text comes from outside (ADR 0054). The drive below runs
        // its op, so the op holds the mark of outside text (ADR 0033). A
        // restart builds the marks clear, so they are read first: a later
        // read would clear this mark again.
        if let Err(error) = self.know_marks().await {
            tracing::warn!(error = %format!("{error:#}"), "reading the marks failed");
        }
        self.kit.untrusted.see();
        let id = self.routing.assistant().clone();
        let before = match self.op_state(&id).await {
            Ok(before) => before,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "reading the assistant failed");
                None
            }
        };
        let before = before.as_deref().map(Conversation::state);
        // As in `attend`, no run takes a message that a paused assistant
        // holds.
        if before.is_none_or(|state| state.status == autumn_harvest_agent::AgentStatus::Open) {
            self.kit.presence.goals.expect_batch(senders);
        }
        let ticked = self.tick().await;
        self.settle_goals(&id, before).await;
        if let Err(error) = ticked {
            tracing::warn!(error = %format!("{error:#}"), "driving after a camel batch failed");
            return;
        }
        match sqlite::state(&self.rt, self.routing.assistant()).await {
            Ok(Some(state)) => tracing::debug!(
                answer = state.last_answer.as_deref().unwrap_or_default(),
                "the assistant answered a camel message"
            ),
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "reading the assistant failed"),
        }
    }

    /// The committed state of the assistant, if it runs.
    ///
    /// # Errors
    ///
    /// Returns an error when the query fails.
    pub fn state(
        &self,
    ) -> impl Future<Output = Result<Option<autumn_harvest_agent::AgentState>>> + Send + 'static
    {
        // The query starts now, so the future holds no borrow of the runtime.
        // The query future is large, so it lives on the heap. Each caller
        // then awaits a small future.
        let query = Box::pin(sqlite::state(&self.rt, self.routing.assistant()));
        async move { Ok(query.await?) }
    }

    /// The committed state of the assistant run `id`, which an op reads
    /// before it is sent and after its drive.
    ///
    /// The engine records the state as a snapshot at the start of each run
    /// and after each op, and the runtime query gives that same state by a
    /// replay of the run. The snapshot reader walks only the events after
    /// its last read, so it goes first. The query answers when the
    /// snapshot cannot: no running run, a run with no snapshot yet, a
    /// snapshot that the engine left out, or a failed read.
    ///
    /// # Errors
    ///
    /// Returns an error when the query fails.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the job loop future must be Send, and the daemon is not Sync"
    )]
    async fn op_state(&mut self, id: &AgentId) -> Result<Option<Arc<Conversation>>> {
        match reads::committed_state(&self.state_reader, &self.kit.runtime, id) {
            Ok(reads::Committed::State(state)) => return Ok(Some(state)),
            Ok(reads::Committed::NoRun | reads::Committed::Unknown) => {}
            Err(error) => {
                tracing::debug!(error = %format!("{error:#}"), "the snapshot read failed, so the query reads the state");
            }
        }
        Ok(sqlite::state(&self.rt, id)
            .await?
            .map(|state| Arc::new(Conversation::new(state))))
    }

    /// Drives the op of a message or a decision on the assistant run `id`.
    ///
    /// The owner can stop the op in an editor while it runs. Its later
    /// tool calls fail then, but a call that waits for a decision still
    /// waits. So a stop during the drive sends the run an interrupt, and
    /// the drive goes on: the wait ends, and the op stops at its next step
    /// (ADR `the-assistant-in-an-editor`). An interrupt that comes when no
    /// op runs is stale, and the next op drops it.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime fails.
    pub(crate) async fn drive_op(&mut self, id: &AgentId) -> Result<Option<RunState>> {
        let run = busy::drive(&mut self.rt, &self.kit.runtime, id).await;
        #[cfg(feature = "acp")]
        let stopped = self.live.take_stop();
        #[cfg(not(feature = "acp"))]
        let stopped = false;
        self.driven(id, run.map_err(Into::into), stopped).await
    }

    /// Drives the assistant run `id` with no message of its own: a
    /// heartbeat, a wake, or an op that goes on. The owner can stop that op
    /// too (ADR `the-owner-stops-any-op`). A stop of the message that waits
    /// behind this drive keeps its mark for the op of that message.
    ///
    /// A due tick runs in any drive of the assistant, so each one goes
    /// through here or through [`Self::drive_op`].
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime fails.
    async fn drive_unasked(&mut self, id: &AgentId) -> Result<Option<RunState>> {
        let run = busy::drive(&mut self.rt, &self.kit.runtime, id).await;
        self.driven(id, run.map_err(Into::into), false).await
    }

    /// Ends a drive of the assistant run `id`, which gave `run`. When
    /// the owner stopped its op, by its message (`stopped`) or by its run,
    /// the run gets an interrupt and drives once more.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime fails.
    async fn driven(
        &mut self,
        id: &AgentId,
        run: Result<Option<RunState>>,
        stopped: bool,
    ) -> Result<Option<RunState>> {
        let halted = self.live.take_halt();
        let run = match run {
            Ok(_) if stopped || halted => match self.interrupt(id) {
                Ok(true) => busy::drive(&mut self.rt, &self.kit.runtime, id)
                    .await
                    .map_err(Into::into),
                Ok(false) => run,
                Err(error) => Err(error),
            },
            run => run,
        };
        // No op runs from here on, also after a drive that failed.
        self.live.rests();
        run
    }

    /// Sends an interrupt to the assistant run `id`. A wait for a decision
    /// ends at the next drive, and the op with it. Returns whether there is
    /// a run.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime fails.
    fn interrupt(&mut self, id: &AgentId) -> Result<bool> {
        let Some(exec) = sqlite::current_run(&self.rt, id)? else {
            return Ok(false);
        };
        let interrupt = serde_json::to_value(autumn_harvest_agent::Interrupt::default())?;
        let key = format!("{}:stop:{exec}", autumn_harvest_agent::INTERRUPT_SIGNAL);
        self.rt.send_signal_idempotent(
            exec,
            autumn_harvest_agent::INTERRUPT_SIGNAL,
            interrupt,
            Some(&key),
        )?;
        Ok(true)
    }

    /// Handles a chat from the local socket. The pieces of its op go to the
    /// reader of its message id.
    async fn chat_request(
        &mut self,
        uid: u32,
        message_id: String,
        text: String,
    ) -> Result<Response> {
        let inbound = cli_inbound(uid, message_id, text)?;
        self.live.begin(inbound.message_id.as_str());
        let answer = self.handle(&inbound, "").await;
        self.live.end();
        answer
    }

    /// Handles one request from the local socket, sent by `uid`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per request kind, and each arm calls one handler"
    )]
    pub async fn handle_request(&mut self, uid: u32, request: Request) -> Response {
        let result = match request {
            // The socket server streams `chat_stream`. Here it is a chat.
            Request::Chat { message_id, text }
            | Request::ChatStream {
                message_id, text, ..
            } => self.chat_request(uid, message_id, text).await,
            Request::ChatFrom {
                message_id,
                from,
                text,
            } => match littleguy_core::colleague::ColleagueId::new(from) {
                Ok(from) => {
                    let text = littleguy_core::colleague::framed(&from, &text);
                    self.chat_request(uid, message_id, text).await
                }
                Err(error) => Ok(Response::Error {
                    message: error.to_string(),
                }),
            },
            owner_only if uid != self.owner_uid => {
                tracing::warn!(uid, request = ?owner_only, "refused an owner request");
                Ok(Response::Error {
                    message: String::from("only the owner of the daemon may do that"),
                })
            }
            // The socket server streams `editor_chat`. Here it is a chat,
            // and only the owner may send one.
            #[cfg(feature = "acp")]
            Request::EditorChat {
                message_id,
                text,
                editor,
            } => {
                let text = crate::editor::framed(&text, editor.as_ref());
                self.chat_request(uid, message_id, text).await
            }
            // The socket server streams `editor_decide`. The op that goes on
            // is the first run that writes, so its editor calls reach the
            // reader of this stream.
            #[cfg(feature = "acp")]
            Request::EditorDecide {
                message_id,
                id,
                approve,
                reason,
                ..
            } => {
                let choice = if approve {
                    crate::approvals::Choice::Approve
                } else {
                    crate::approvals::Choice::Deny(
                        reason
                            .unwrap_or_else(|| String::from(crate::approvals::DEFAULT_DENY_REASON)),
                    )
                };
                self.live.begin(&message_id);
                self.live.expect_first();
                let answer = self.decide_and_resume(id, choice).await;
                self.live.end();
                answer
            }
            // The socket server answers an editor call at once, because the
            // loop waits for it. This arm serves a caller of the loop.
            #[cfg(feature = "acp")]
            Request::EditorAnswer { call, answer } => Ok(crate::editor::answered(
                self.live.answer(&call, answer),
                &call,
            )),
            // The socket server stops an op at once, because the op holds
            // the loop. Here no drive runs, so no op stops.
            #[cfg(feature = "acp")]
            Request::EditorStop { message_id } => Ok(Response::Stopped {
                stopped: self.live.stop(&message_id),
            }),
            #[cfg(feature = "acp")]
            Request::EditorCommand { line } => {
                match crate::editor::parse(&line, jiff::Timestamp::now().as_millisecond()) {
                    Ok(request) => {
                        let response = Box::pin(self.handle_request(uid, request)).await;
                        Ok(crate::editor::answer(&response))
                    }
                    Err(text) => Ok(Response::Reply { text, usage: None }),
                }
            }
            #[cfg(not(feature = "acp"))]
            Request::EditorChat { .. }
            | Request::EditorCommand { .. }
            | Request::EditorDecide { .. }
            | Request::EditorAnswer { .. }
            | Request::EditorStop { .. } => Ok(Response::Error {
                message: String::from("this lg was built without editor support (feature acp)"),
            }),
            Request::Approve { id } => {
                self.decide_and_resume(id, crate::approvals::Choice::Approve)
                    .await
            }
            Request::Deny { id, reason } => {
                let reason =
                    reason.unwrap_or_else(|| String::from(crate::approvals::DEFAULT_DENY_REASON));
                self.decide_and_resume(id, crate::approvals::Choice::Deny(reason))
                    .await
            }
            Request::Undo { id, call } => {
                let by = self.kit.config.owner.to_string();
                self.undo(id, &call, &by).map(noted)
            }
            Request::Reconcile { id, happened } => {
                let by = self.kit.config.owner.to_string();
                self.reconcile(id, happened, &by).map(noted)
            }
            #[cfg(feature = "reversibility")]
            Request::ReversibilityClear { tool } => self.clear_demotion(&tool).await,
            #[cfg(not(feature = "reversibility"))]
            Request::ReversibilityClear { .. } => Ok(Response::Off {
                message: crate::features::missing("reversibility", "reversibility"),
            }),
            Request::SetReflex { name, switch } => self.set_reflex(&name, switch),
            Request::Reload => self
                .reload_file()
                .map(|merge| reload::reloaded(&merge, self.held_sections())),
            Request::UiLink => Ok(self.logins.as_ref().map_or_else(
                || Response::Error {
                    message: String::from("the web pages do not serve in this daemon"),
                },
                |logins| Response::ConnectLink {
                    link: logins.link(),
                },
            )),
            Request::History => self.history().await,
            Request::EditorReplay { conversation } => self.editor_replay(conversation).await,
            Request::Reversibility => self.reversibility().await,
            Request::Unread => self.unread().await,
            Request::MarkSeen { mark, shown } => self.mark_seen(&mark, shown).await,
            Request::Thread => self.thread().await,
            // The same reads as beside the loop (ADR 0038).
            request @ (Request::Approvals
            | Request::Notes
            | Request::MemoryLeft
            | Request::MemoryHeld
            | Request::MemoryEnded
            | Request::SqlProfile
            | Request::Ahead { .. }
            | Request::Lately { .. }
            | Request::Diary { .. }
            | Request::FindPast { .. }
            | Request::Rhythm { .. }
            | Request::BriefWait { .. }
            | Request::Shelf { .. }
            | Request::Reflexes
            | Request::TryReflex { .. }
            | Request::TryDraftReflexes { .. }
            | Request::Sources { .. }
            | Request::Spend { .. }
            | Request::Recall { .. }
            | Request::MemoryHealth
            | Request::MemoryNodes { .. }
            | Request::MemoryNode { .. }
            | Request::Disk
            | Request::DiskSweep { .. }
            | Request::CoachQuotes { .. }
            | Request::CoachTidy { .. }
            | Request::CoachRepeats { .. }
            | Request::Plans
            | Request::Running
            | Request::StopRun { .. }
            | Request::TabCounts
            | Request::Conversations
            | Request::Conversation { .. }
            | Request::EditorThread { .. }) => {
                self.view().answer(&request).await.unwrap_or_else(|| {
                    Ok(Response::Error {
                        message: String::from("this read cannot be answered"),
                    })
                })
            }
            request @ (Request::MemoryKeep { .. } | Request::MemoryDrop { .. }) => {
                #[cfg(feature = "held-memory")]
                let response = self.held_request(request).await;
                #[cfg(not(feature = "held-memory"))]
                let response = held::refused(&request);
                response
            }
            Request::MemoryRestore { id } => {
                #[cfg(feature = "fact-conflicts")]
                let response = self.restore_end(id).await;
                #[cfg(not(feature = "fact-conflicts"))]
                let response = conflicts::refused(&id);
                response
            }
            Request::MemoryEnd { block, text } => {
                #[cfg(feature = "fact-conflicts")]
                let response = self.end_entry(&block, &text).await;
                #[cfg(not(feature = "fact-conflicts"))]
                let response = conflicts::refused(&(block, text));
                response
            }
            request @ (Request::MemoryMerge { .. } | Request::MemoryUnmerge { .. }) => {
                Ok(self.merge_request(request).await)
            }
            request @ (Request::Subthreads
            | Request::SubthreadShow { .. }
            | Request::SubthreadOpen { .. }
            | Request::SubthreadRename { .. }
            | Request::SubthreadArchive { .. }
            | Request::SubthreadRestore { .. }
            | Request::SubthreadUnanswered { .. }
            | Request::SubthreadResend { .. }
            | Request::SubthreadDismiss { .. }
            | Request::InSubthread { .. }) => Ok(no_threads(&request)),
            Request::NewConversation => self.new_conversation_and_mark().await,
            Request::Workspace => self.workspace_files().await,
            Request::WorkspaceFile { path } => self.workspace_file(path).await,
            request @ (Request::Skills
            | Request::SkillConsolidation
            | Request::AcceptSkill { .. }
            | Request::RerunSkillEvals { .. }
            | Request::RerunDraftEvals { .. }
            | Request::DeclineSkill { .. }
            | Request::KeepSkillApart { .. }
            | Request::DeclineSkillMerge { .. }
            | Request::ProposeMerge { .. }
            | Request::AddSkill { .. }
            | Request::RetireSkill { .. }
            | Request::VetKept { .. }
            | Request::Metaskill
            | Request::SetMetaskill { .. }
            | Request::DecideMetaskillEdit { .. }
            | Request::CompareSkillModes) => Box::pin(self.skills_request(request)).await,
            #[cfg(feature = "skills")]
            request @ (Request::RunLessonEvals { .. }
            | Request::LessonEvals { .. }
            | Request::CancelLessonEvals { .. }) => self.lessons_request(request),
            #[cfg(not(feature = "skills"))]
            Request::RunLessonEvals { .. }
            | Request::LessonEvals { .. }
            | Request::CancelLessonEvals { .. } => Ok(Response::Error {
                message: crate::features::missing("lesson evals", "skills"),
            }),
            #[cfg(feature = "session-cases")]
            request @ (Request::SessionCases { .. }
            | Request::EditSessionCase { .. }
            | Request::DropSessionCase { .. }) => self.session_cases_request(&request),
            #[cfg(not(feature = "session-cases"))]
            Request::SessionCases { .. }
            | Request::EditSessionCase { .. }
            | Request::DropSessionCase { .. } => Ok(Response::Error {
                message: crate::features::missing("test cases from past messages", "session-cases"),
            }),
            #[cfg(feature = "skill-improve")]
            request @ (Request::SkillImprovements { .. } | Request::ImproveSkill { .. }) => {
                self.improve_request(request)
            }
            #[cfg(not(feature = "skill-improve"))]
            Request::SkillImprovements { .. } => Ok(Response::Off {
                message: crate::features::missing("a run that improves a skill", "skill-improve"),
            }),
            #[cfg(not(feature = "skill-improve"))]
            Request::ImproveSkill { .. } => Ok(Response::Error {
                message: crate::features::missing("a run that improves a skill", "skill-improve"),
            }),
            request @ (Request::MutantRuns { .. } | Request::OpenMutantBranch { .. }) => {
                #[cfg(feature = "mutants")]
                let response = self.mutants_request(request).await;
                #[cfg(not(feature = "mutants"))]
                let response = Ok(mutants::off(&request));
                response
            }
            request @ (Request::Patches
            | Request::OpenPatch { .. }
            | Request::DeclinePatch { .. }) => self.patches_request(request).await,
            request @ (Request::Scripts
            | Request::AcceptScript { .. }
            | Request::DeclineScript { .. }
            | Request::RetireScript { .. }
            | Request::AddScript { .. }) => self.scripts_request(request),
            #[cfg(feature = "plans")]
            Request::Decide { decision, id } => self.decide_plan(decision, id),
            #[cfg(not(feature = "plans"))]
            Request::Decide { .. } => Ok(Response::Error {
                message: crate::features::missing("goals and ideas", "plans"),
            }),
            Request::Pair { code } => self.pair(&code),
            Request::Pairs => Ok(self.pairs()),
            Request::Unpair { sender } => self.unpair(&sender),
            #[cfg(feature = "oauth")]
            request @ (Request::Connect { .. }
            | Request::Connections
            | Request::Disconnect { .. }) => {
                oauth_request(self.connections.as_ref(), request).await
            }
            #[cfg(not(feature = "oauth"))]
            Request::Connections => Ok(Response::Off {
                message: crate::features::missing("an OAuth connection", "oauth"),
            }),
            #[cfg(not(feature = "oauth"))]
            Request::Connect { .. } | Request::Disconnect { .. } => Ok(Response::Error {
                message: crate::features::missing("an OAuth connection", "oauth"),
            }),
            #[cfg(feature = "refine")]
            request @ (Request::RefinePropose
            | Request::Overlays
            | Request::OverlayShow { .. }
            | Request::OverlayPut { .. }
            | Request::OverlayActivate { .. }
            | Request::OverlayRollback) => Box::pin(self.refine_request(request)).await,
            #[cfg(feature = "prompt-optimizer")]
            request @ (Request::PromptCases
            | Request::PromptCasePut { .. }
            | Request::PromptCaseDelete { .. }
            | Request::PromptCaseDraft { .. }
            | Request::PromptOptimize { .. }
            | Request::PromptMeasure { .. }
            | Request::PromptRun { .. }) => Box::pin(self.prompt_request(request)).await,
            #[cfg(not(feature = "prompt-optimizer"))]
            Request::PromptCases => Ok(Response::Off {
                message: crate::features::missing("the prompt optimizer", "prompt-optimizer"),
            }),
            #[cfg(not(feature = "prompt-optimizer"))]
            Request::PromptCasePut { .. }
            | Request::PromptCaseDelete { .. }
            | Request::PromptCaseDraft { .. }
            | Request::PromptOptimize { .. }
            | Request::PromptMeasure { .. }
            | Request::PromptRun { .. } => Ok(Response::Error {
                message: crate::features::missing("the prompt optimizer", "prompt-optimizer"),
            }),
            #[cfg(not(feature = "refine"))]
            Request::Overlays => Ok(Response::Off {
                message: crate::features::missing("lg refine", "refine"),
            }),
            #[cfg(not(feature = "refine"))]
            Request::RefinePropose
            | Request::OverlayShow { .. }
            | Request::OverlayPut { .. }
            | Request::OverlayActivate { .. }
            | Request::OverlayRollback => Ok(Response::Error {
                message: crate::features::missing("lg refine", "refine"),
            }),
        };
        result.unwrap_or_else(|error| {
            tracing::error!(error = %format!("{error:#}"), "a request failed");
            Response::Error {
                message: format!("{error:#}"),
            }
        })
    }

    /// Routes one message, runs it, and returns the answer. `reply_to` is
    /// where a pairing prompt would go.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot record, run or read the op.
    pub async fn handle(&mut self, inbound: &Inbound, reply_to: &str) -> Result<Response> {
        self.handle_op(inbound, reply_to, false).await
    }

    /// The harness model of the unattended calls: the batch model when the
    /// owner turned it on, else `None` (ADR `unhurried-turns-go-by-batch`).
    fn unattended_model(&self) -> Option<&'static str> {
        self.kit.batching.unattended()
    }

    /// The run that the next op takes, to name as attended when a tick may
    /// change its workspace (ADR `a-tick-writes-its-workspace`). `before` is
    /// the state after the drive that ran each due tick. The daemon names
    /// it with [`Self::attend`] only once the engine took the op.
    ///
    /// The op takes the next run, unless a tick falls due before the op
    /// starts. Then the tick takes it. So with a wake due within
    /// [`crate::ticks::DUE_MARGIN_MS`], the run is not known. With no run
    /// yet, it is not known either. In both cases the first attended run
    /// that asks is the run of the op. The engine marks a tick as
    /// unattended, so a tick that comes first does not take that place
    /// (issue #370).
    fn attendance(
        &self,
        before: Option<&autumn_harvest_agent::AgentState>,
    ) -> crate::ticks::Attendance {
        use crate::ticks::Attendance;
        let Some(state) = before else {
            return Attendance::First;
        };
        let now = (self.clock)().as_millisecond();
        if crate::ticks::wake_near(state, now) {
            return Attendance::First;
        }
        Attendance::Run(run_id(state, state.segments))
    }

    /// Names the run of an op that the engine took, and gives it `ask` as
    /// its goal (ADR `a-provider-call-says-why`). A paused assistant holds
    /// the op and runs it later, in a run that nobody can know now. So
    /// with `paused`, no run takes the goal.
    fn attend(&self, attendance: crate::ticks::Attendance, ask: String, paused: bool) {
        if paused {
            self.kit.presence.goals.end();
        } else {
            let run = match &attendance {
                crate::ticks::Attendance::First => None,
                crate::ticks::Attendance::Run(run) => Some(run.clone()),
            };
            self.kit.presence.goals.expect(run, ask);
        }
        if !self.kit.config.unattended_acts() {
            return;
        }
        let attended = &self.kit.presence.attended;
        // A heartbeat of the main chat asked for this turn, so no person
        // watches it.
        if self.kit.presence.turn.unattended() {
            attended.first(false);
            return;
        }
        match attendance {
            crate::ticks::Attendance::First => attended.first(true),
            crate::ticks::Attendance::Run(run) => attended.name(&run),
        }
    }

    /// Settles the goals of the ops that this drive ran, on the assistant
    /// `id` with the state `before` the drive (ADR
    /// `a-provider-call-says-why`).
    async fn settle_goals(
        &mut self,
        id: &AgentId,
        before: Option<&autumn_harvest_agent::AgentState>,
    ) {
        let goals = Arc::clone(&self.kit.presence.goals);
        match self.op_state(id).await {
            Ok(Some(state)) => {
                let ran = before
                    .filter(|before| before.incarnation == state.incarnation)
                    .map_or(0, |before| before.segments);
                let ended = state.segments.saturating_sub(ran);
                goals.settle(&state.incarnation, state.segments, ended);
            }
            Ok(None) => goals.end(),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the run of an op is not known");
                goals.end();
            }
        }
    }

    /// Sends the op of `inbound` to the assistant `id`. Returns the usage
    /// mark before the op, and whether the engine took the op. A duplicate
    /// is not taken. With `held`, the run of the op may only read, and a
    /// run that no op takes is free again.
    fn send_op(
        &mut self,
        id: &AgentId,
        inbound: &Inbound,
        held: bool,
        before: Option<&autumn_harvest_agent::AgentState>,
    ) -> Result<(usage::Mark, bool)> {
        #[cfg(feature = "camel")]
        let taken = self.hold_op(inbound, held, before)?;
        #[cfg(not(feature = "camel"))]
        let _ = (held, before);
        let key = inbound.message_id.as_str();
        // The gate line of `route_gate` goes under the clock line (ADR
        // `a-gate-picks-the-context`). A send takes it, so it names the
        // context of one message only.
        // The block of a task skill goes under the gate line (ADR
        // `a-metaskill-writes-the-skill`).
        #[cfg(feature = "skills")]
        let body = self.kit.task_block.take().map_or_else(
            || inbound.text.clone(),
            |block| format!("{block}\n{}", inbound.text),
        );
        #[cfg(not(feature = "skills"))]
        let body = inbound.text.clone();
        #[cfg(feature = "gate")]
        let headed = self
            .kit
            .gate_line
            .take()
            .map_or_else(|| body.clone(), |line| format!("{line}\n{body}"));
        #[cfg(not(feature = "gate"))]
        let headed = body;
        let sent = usage::mark(&self.rt, id).and_then(|mark| {
            // The model reads the time at the head of the message (ADR 0065).
            #[cfg(feature = "clock")]
            let stamped = self.kit.config.clock_on().then(|| {
                crate::clock::stamped(
                    &headed,
                    (self.clock)(),
                    &crate::clock::zone(&self.kit.config.memory.timezone),
                )
            });
            #[cfg(feature = "clock")]
            let text = stamped.as_deref().unwrap_or(&headed);
            #[cfg(not(feature = "clock"))]
            let text = headed.as_str();
            let op = AgentOp::message_with_id(text, key);
            let outcome = sqlite::send(&mut self.rt, id, &op, Some(key))
                .map_err(crate::message_cap::explain)?;
            Ok((mark, outcome.signal_delivered))
        });
        #[cfg(feature = "camel")]
        if let Some(run) = taken
            && !sent.as_ref().is_ok_and(|(_, delivered)| *delivered)
        {
            self.release_run(&run)?;
        }
        sent
    }

    /// Issues a pairing code to the stranger that sent `inbound`.
    fn issue_code(&mut self, inbound: &Inbound, reply_to: &str) -> Response {
        let pending = Pending {
            channel: inbound.channel.clone(),
            sender: inbound.sender.clone(),
            reply_to: reply_to.to_owned(),
            message_id: inbound.message_id.clone(),
            issued_at: now_secs(),
        };
        let code = self.pending.issue(pending, fresh_code);
        tracing::info!(sender = %inbound.sender, issued = code.is_some(), "a stranger asked to pair");
        Response::Pairing {
            code: code.map(|code| code.to_string()),
        }
    }

    /// Sets the marks of the op of `inbound` from the transcript of
    /// `before`. The transcript says whether the conversation holds
    /// untrusted input. A colleague is not the owner. While its message is
    /// in the conversation, each call that does more than read waits for
    /// the owner (ADR `a-colleague-is-not-the-owner`).
    fn mark_input(&self, before: Option<&autumn_harvest_agent::AgentState>, inbound: &Inbound) {
        let transcript = before.map_or(&[][..], |state| &state.transcript);
        self.kit.untrusted.reset(transcript);
        let colleague = self.kit.untrusted.colleague();
        colleague.reset(transcript);
        if crate::guard::is_colleague_text(&inbound.text) {
            colleague.see();
        }
    }

    /// Runs one message as [`Self::handle`] does. With `held`, the run of
    /// its op may only read (ADR 0054).
    async fn handle_op(
        &mut self,
        inbound: &Inbound,
        reply_to: &str,
        held: bool,
    ) -> Result<Response> {
        // Each task skill that the op writes gets its outcome (ADR
        // `a-metaskill-writes-the-skill`). The steps note the op.
        #[cfg(feature = "skills")]
        {
            self.kit.task_op = None;
        }
        let response = self.op_steps(inbound, reply_to, held).await;
        #[cfg(feature = "skills")]
        self.settle_task_skills(&response);
        response
    }

    /// The steps of [`Self::handle_op`].
    #[expect(
        clippy::too_many_lines,
        reason = "the op runs its steps in one order: route, send, drive, settle, record"
    )]
    async fn op_steps(
        &mut self,
        inbound: &Inbound,
        reply_to: &str,
        held: bool,
    ) -> Result<Response> {
        self.op_stop = None;
        let id = match route(&self.routing, inbound) {
            Route::Agent(id) => id,
            Route::Pairing => return Ok(self.issue_code(inbound, reply_to)),
            Route::Drop => {
                tracing::info!(channel = %inbound.channel, sender = %inbound.sender, "dropped a message");
                return Ok(Response::Dropped);
            }
        };
        if let Some(approval) = self.waiting {
            return Ok(self.busy_response(approval));
        }
        // A person wrote, so a new chain of wakes starts. The store keeps
        // the mark, so a restart does not lose it (#131).
        #[cfg(feature = "followups")]
        if from_person(inbound)
            && let Some(stores) = self.kit.stores.as_ref()
            && let Err(error) = stores.mark_person()
        {
            // The message continues. The chain counts from the previous mark.
            tracing::warn!(%error, "the store did not write the time of the message");
        }
        #[cfg(feature = "council")]
        let started = (self.clock)();
        // A new profile reaches the run before this message.
        self.reload_profile().await?;
        // `discover_skills` reads the skills folder, and `load_skill` reads
        // the overlay. So the overlay takes a change of the folder before
        // the op, or the op can find a skill that it cannot load.
        #[cfg(feature = "skills")]
        self.sync_skills().await;
        // A tick that is due already runs first, so the op of this message
        // is the next segment, and its run id is known before it starts.
        self.drive_unasked(&id).await?;
        let before = self.op_state(&id).await?;
        // A tick that ran first can bring news. Keep it before the op can
        // push it out of the window or wait for a decision.
        if let Some(state) = &before {
            keep_news_of(&self.kit, Arc::clone(state.spine()));
        }
        let before = before.as_deref().map(Conversation::state);
        let failures_before = before.map_or(0, |state| state.failures);
        self.mark_input(before, inbound);
        // The task skills of this op come after the ticks that ran first.
        // A tick keeps its own rows (ADR `a-metaskill-writes-the-skill`).
        #[cfg(feature = "skills")]
        self.mark_task_op(inbound, before.map(|state| run_id(state, state.segments)));
        // The gate names the context that fits the message (ADR
        // `a-gate-picks-the-context`). It may ask a model, which takes
        // time. So the run of the op is named after it.
        #[cfg(feature = "gate")]
        let routed = self.route_gate(inbound).await;
        // A trial of the metaskill writes a task skill for each op, with
        // or without a gate (ADR `a-metaskill-writes-the-skill`).
        #[cfg(feature = "skills")]
        self.write_always_block(inbound).await;
        // With no run yet, nothing can run before this op: the first run
        // that writes is its run. A wake that is near may take the run
        // that the op expects. Then no run is named, so no piece of a tick
        // reaches the reader, and no tick reaches the files of an editor.
        // The answer still comes whole at the end.
        match before {
            Some(state) if crate::ticks::wake_near(state, (self.clock)().as_millisecond()) => {
                tracing::info!("a wake is due before this op, so its pieces go to no reader");
            }
            Some(state) => self.live.expect(&run_id(state, state.segments)),
            None => self.live.expect_first(),
        }
        let attend = self.attendance(before);
        let paused =
            before.is_some_and(|state| state.status != autumn_harvest_agent::AgentStatus::Open);
        let sent = self.send_op(&id, inbound, held, before);
        let run = match sent {
            Ok((mark, true)) => {
                // Only an op that the engine took runs. A duplicate names no
                // run, or the next tick would take its name.
                self.attend(attend, crate::purpose::ask_of(inbound), paused);
                self.drive_op(&id).await.map(|run| (mark, Some(run)))
            }
            Ok((mark, false)) => Ok((mark, None)),
            Err(error) => Err(error),
        };
        // The first mode ends with the op, also when the op failed.
        self.kit.presence.attended.first(false);
        self.settle_goals(&id, before).await;
        let (mark, run) = run?;
        self.op_words = Some(inbound.text.clone());
        let Some(run) = run else {
            // The newest answer can be the answer to another person, so the
            // words of this message find its own.
            return Ok(Response::Duplicate {
                last_answer: before
                    .and_then(|state| whose::again(&state.transcript, &inbound.text)),
            });
        };
        let requester = Service::from_name(inbound.channel.as_str())
            .map_or(Requester::Cli, |service| {
                Requester::Chat(service, reply_to.to_owned())
            });
        if let Some(approval) = self.settle_op(&id, before, run, &requester).await? {
            // The op ends after the decision, so `resume` records its loads.
            #[cfg(feature = "gate")]
            {
                self.kit.gate_waiting =
                    Some((routed, inbound.message_id.clone(), inbound.text.clone()));
            }
            return Ok(self.waiting_response(approval));
        }
        let state = self.op_state(&id).await?;
        #[cfg(feature = "gate")]
        self.record_loads(
            &routed,
            state.as_deref().map(Conversation::state),
            (&inbound.message_id, &inbound.text),
        );
        // The proposals of this op get their marks before any answer.
        #[cfg(feature = "council")]
        self.mark_proposals(started, state.as_deref().map(Conversation::state))?;
        let Some(state) = state else {
            return Ok(Response::NoAnswer {
                reason: String::from("the assistant has no running run"),
            });
        };
        #[cfg(feature = "aletheia")]
        self.keep_research(&state.transcript);
        // A tick that ran after the op can bring news.
        keep_news_of(&self.kit, Arc::clone(state.spine()));
        // The state names the last op of the drive. When a tick ran after
        // this message, its answer, stop and failures are the tick's. Then
        // the answer of this message is in the transcript.
        let alone = whose::alone(before.map(whose::Mark::of).as_ref(), &state);
        // The answer stands even when the ledger cannot be read. A tick
        // that ran after the op in the same drive counts in it too.
        let usage = usage::since(&self.rt, mark)
            .inspect_err(|error| tracing::warn!(%error, "the usage of an op is not known"))
            .ok();
        if !alone {
            self.op_stop = self.stop_beside_ticks(&id, before, &state);
            return Ok(with_usage(
                answer_in(&state.transcript, &inbound.text),
                usage,
            ));
        }
        if state.failures > failures_before {
            return Ok(Response::NoAnswer {
                reason: state
                    .last_error
                    .clone()
                    .unwrap_or_else(|| String::from("the op failed")),
            });
        }
        self.op_stop = state.last_stop;
        Ok(with_usage(
            answer_of(
                state.last_stop,
                state.last_answer.as_deref().unwrap_or_default(),
            ),
            usage,
        ))
    }

    /// Handles one Discord direct message, as [`Self::chat`] does.
    ///
    /// # Errors
    ///
    /// As [`Self::chat`].
    #[cfg(test)]
    pub async fn discord(&mut self, message: &DmMessage) -> Result<Option<Outgoing>> {
        self.chat(Service::Discord, message).await
    }

    /// Handles one direct message on `service`. Returns the reply to send,
    /// if any. A message whose reply went out already gets none.
    ///
    /// # Errors
    ///
    /// Returns an error when the author id is not a user id of the service,
    /// or the runtime fails.
    pub async fn chat(
        &mut self,
        service: Service,
        message: &DmMessage,
    ) -> Result<Option<Outgoing>> {
        let channel = ChannelId::new(service.name())?;
        let sender = chat_sender(service, &message.author_id)?;
        if self.store.is_delivered(&channel, &sender, &message.id) {
            return Ok(None);
        }
        let inbound = Inbound {
            channel,
            sender: sender.clone(),
            message_id: chat_message_id(service, message)?,
            text: message.content.clone(),
        };
        let response = if self.waiting.is_some() {
            // A request waits. Only a message for the assistant waits with
            // it, and runs after the decision. A stranger gets the answer
            // of the route at once, so a stranger never grows the held
            // queue.
            match route(&self.routing, &inbound) {
                Route::Agent(_) => {
                    let known = self.held.iter().any(|(held, m)| {
                        *held == service && m.id == message.id && m.channel_id == message.channel_id
                    });
                    if !known {
                        self.held.push_back((service, message.clone()));
                    }
                    return Ok(None);
                }
                Route::Pairing => self.issue_code(&inbound, &message.channel_id),
                Route::Drop => return Ok(None),
            }
        } else {
            self.handle(&inbound, &message.channel_id).await?
        };
        let (text, track) = match response {
            Response::Reply { text, .. } => (text, true),
            // The op ran before, but its reply did not go out.
            Response::Duplicate { last_answer } => (
                last_answer.unwrap_or_else(|| String::from("(no answer yet)")),
                true,
            ),
            Response::NoAnswer { reason } => (format!("Sorry, I could not answer: {reason}"), true),
            // One loop sends the replies of a service, so many replies to a
            // stranger would hold the answer to the owner.
            Response::Pairing { code } => {
                let known = code.as_deref().and_then(PairingCode::parse);
                if !self.pending.tells(known.as_ref(), now_secs()) {
                    return Ok(None);
                }
                (pairing_text(code.as_deref()), false)
            }
            Response::Waiting { approval, .. } => (self.waiting_text(approval), true),
            _ => return Ok(None),
        };
        Ok(Some(Outgoing {
            channel_id: message.channel_id.clone(),
            text,
            track: track.then_some(sender),
            message_id: message.id.clone(),
        }))
    }

    /// Records that the reply to `message_id` went out. The service is the
    /// one that `sender` names.
    ///
    /// # Errors
    ///
    /// Returns an error when `sender` names no chat service, or the pairing
    /// store does not save.
    pub fn delivered(&mut self, sender: &SenderId, reply_to: &str, message_id: &str) -> Result<()> {
        let (service, _) = Service::split_sender(sender.as_str())
            .with_context(|| format!("`{sender}` is not a chat user"))?;
        let channel = ChannelId::new(service.name())?;
        self.store.delivered(&channel, sender, reply_to, message_id)
    }

    /// The cursor of each allowed sender of `service` with a known DM
    /// channel.
    #[must_use]
    pub fn cursors(&self, service: Service) -> Vec<Cursor> {
        let Ok(channel) = ChannelId::new(service.name()) else {
            return Vec::new();
        };
        let allowed: BTreeSet<&SenderId> = self.routing.allowed(&channel).collect();
        self.store
            .entries()
            .filter(|e| e.channel == channel && allowed.contains(&e.sender))
            .filter(|e| !e.reply_to.is_empty() && !e.delivered.is_empty())
            .map(|e| Cursor {
                channel_id: e.reply_to.clone(),
                after: e.delivered.clone(),
            })
            .collect()
    }

    /// Redeems a pairing code.
    fn pair(&mut self, code: &str) -> Result<Response> {
        let Some(code) = PairingCode::parse(code) else {
            return Ok(Response::Error {
                message: String::from("that is not a pairing code"),
            });
        };
        let Some(pending) = self.pending.redeem(&code, now_secs()) else {
            return Ok(Response::Error {
                message: String::from("no live pairing has that code. Codes last 10 minutes"),
            });
        };
        if !self.routing.allow(&pending.channel, pending.sender.clone()) {
            bail!("the channel {} takes no senders", pending.channel);
        }
        let delivered = cursor_of(&pending.message_id);
        self.store.put(Entry {
            channel: pending.channel,
            sender: pending.sender.clone(),
            reply_to: pending.reply_to,
            delivered,
            paired: true,
        })?;
        tracing::info!(sender = %pending.sender, "paired a sender");
        Ok(Response::Paired {
            sender: pending.sender.to_string(),
        })
    }

    /// The text turns of the assistant conversation, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read the state.
    fn history(&self) -> impl Future<Output = Result<Response>> + Send + 'static {
        // The query starts now, so the future holds no borrow of the daemon.
        let query = self.state();
        async move {
            let state = query.await?;
            let turns = state.map_or_else(Vec::new, |state| turns(&state.transcript));
            Ok(Response::History { turns })
        }
    }

    /// The turns that a reopened thread of an editor shows, read by the
    /// loop when the snapshot cannot give the state.
    #[cfg(feature = "acp-load")]
    fn editor_replay(
        &self,
        conversation: Option<i64>,
    ) -> impl Future<Output = Result<Response>> + Send + 'static {
        // Read the kept ops before the state. Then the window is at least as
        // new as each op.
        let view = self.view();
        let kept = replay::kept(&view.runtime, &view.assistant, conversation);
        // The query starts now, so the future holds no borrow of the daemon.
        let query = self.state();
        async move {
            let window = query
                .await?
                .map_or_else(Vec::new, |state| turns(&state.transcript));
            Ok(replay::answer(kept?, window))
        }
    }

    /// The replay is off in a build without it.
    #[cfg(not(feature = "acp-load"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with the replay reads the state of the daemon"
    )]
    fn editor_replay(&self, _conversation: Option<i64>) -> std::future::Ready<Result<Response>> {
        std::future::ready(Ok(Response::Error {
            message: crate::features::missing("reopening an editor thread", "acp-load"),
        }))
    }

    /// The reversibility counters of the assistant, read by the loop when
    /// the snapshot cannot give the state (ADR
    /// `write-reversibility-in-shadow`).
    #[cfg(feature = "reversibility")]
    fn reversibility(&self) -> impl Future<Output = Result<Response>> + Send + 'static {
        // The query starts now, so the future holds no borrow of the daemon.
        let query = self.state();
        let config = self.kit.config.clone();
        async move {
            let state = query.await?;
            Ok(reversibility::answer(&config, state.as_ref()))
        }
    }

    /// Turns the switch of the reflex `name` to `switch`.
    #[cfg(feature = "reflexes")]
    fn set_reflex(
        &mut self,
        name: &str,
        switch: littleguy_core::reflex_verdict::Switch,
    ) -> Result<Response> {
        let stores = self.kit.stores()?;
        reflexes::set(&self.kit.reflex_rules(), &stores, name, switch)
    }

    /// No reflex has a switch in a build without them.
    #[cfg(not(feature = "reflexes"))]
    fn set_reflex(
        &self,
        _name: &str,
        _switch: littleguy_core::reflex_verdict::Switch,
    ) -> Result<Response> {
        reflex_list(&self.kit.config, None)
    }

    /// Reversibility is off in a build without it.
    #[cfg(not(feature = "reversibility"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with reversibility reads the state of the assistant"
    )]
    fn reversibility(&self) -> std::future::Ready<Result<Response>> {
        std::future::ready(Ok(Response::Off {
            message: crate::features::missing("reversibility", "reversibility"),
        }))
    }

    /// How many turns that the assistant sent on its own came after the
    /// seen mark.
    ///
    /// # Errors
    ///
    /// Returns an error when the stores do not open, or the runtime cannot
    /// read the state.
    async fn unread(&mut self) -> Result<Response> {
        let stores = self.kit.stores()?;
        let kept = stores.kept_news()?;
        let state = self.state().await?;
        unread_of(&spine_at(state.as_ref()), &stores, &kept)
    }

    /// The chat thread with the kept news that left the window.
    ///
    /// # Errors
    ///
    /// Returns an error when the stores do not open or fail, or the
    /// runtime cannot read the state.
    async fn thread(&mut self) -> Result<Response> {
        let kept = self.kit.stores()?.kept_news()?;
        let state = self.state().await?;
        Ok(thread_of(&spine_at(state.as_ref()), &kept))
    }

    /// Keeps `mark` as the point that the owner saw last, and drops the
    /// kept news that the page showed.
    ///
    /// # Errors
    ///
    /// Returns an error when the stores do not open or cannot write, or
    /// the runtime cannot read the state.
    async fn mark_seen(
        &mut self,
        mark: &crate::protocol::SeenMark,
        shown: u64,
    ) -> Result<Response> {
        let stores = self.kit.stores()?;
        let state = self.state().await?;
        mark_seen(&spine_at(state.as_ref()), &stores, mark, shown)
    }

    /// Starts a new conversation, and marks its empty thread as seen. The
    /// old marks name turns that are gone. A copy of the last seen turn in
    /// the new thread must not hide its news.
    ///
    /// # Errors
    ///
    /// Returns an error when the clear fails, or the stores cannot write.
    async fn new_conversation_and_mark(&mut self) -> Result<Response> {
        let answer = self.new_conversation().await?;
        if matches!(answer, Response::Cleared) {
            self.kit
                .stores()?
                .mark_seen(&crate::protocol::SeenMark::default())?;
        }
        Ok(answer)
    }

    /// Starts a new conversation: the assistant forgets its transcript. The
    /// engine clears the flow labels of the transcript too. Memory, notes
    /// and the workspace stay.
    ///
    /// A call that waits for a decision holds the op of the run, so the
    /// owner decides it first. The key names the segment that the clear
    /// follows, so a retry of one clear clears once.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read the state, send the op
    /// or drive the run.
    /// Keeps the sweep findings and the fetched pages of `transcript` in
    /// AletheiaDB, in the background (ADR 0050). With memory off, or with
    /// no store, it keeps nothing.
    #[cfg(feature = "aletheia")]
    fn keep_research(&self, transcript: &[autumn_harvest_agent::ChatMessage]) {
        keep_research(&self.kit, transcript);
    }

    /// Sets the marks from the transcript once after the start, so a
    /// resumed or scheduled run after a restart keeps the rules. The mark
    /// of outside text holds across a restart (ADR 0033), and so does the
    /// colleague mark (ADR `a-colleague-is-not-the-owner`). A restart
    /// builds both clear, and the next op may come after a drive. The same
    /// read tells the delivery which kind of wake the engine timer holds,
    /// and gives the plan a wake that came due while the daemon was down.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read the state.
    pub(super) async fn know_marks(&mut self) -> Result<()> {
        let colleague = Arc::clone(self.kit.untrusted.colleague());
        // Each reset of the colleague mark resets the mark of outside text
        // too, so one flag says that both are known.
        if colleague.known() {
            return Ok(());
        }
        // A run that no drive started yet has no state to query. It has no
        // transcript either, so the marks stay clear and unknown.
        match sqlite::state(&self.rt, self.routing.assistant()).await {
            Ok(state) => {
                // A wake that came due while the daemon was down fires in
                // the first drive, before this process arms one. So the
                // delivery takes its kind from the timer of the engine, and
                // the plan waits for its tick. Else the daemon never sees
                // that the tick ran, and a booked wake runs again (issue
                // #585).
                if let Some(state) = &state
                    && self.wake.as_ref().and_then(Wake::armed_at).is_none()
                {
                    self.kit
                        .armed_kind
                        .set(crate::wake::held_kind(&state.heartbeat));
                    let now = (self.clock)();
                    if let Some((kind, at)) =
                        Wake::overdue(&state.heartbeat, state.next_heartbeat_ms, now)
                    {
                        let armed_kind = Arc::clone(&self.kit.armed_kind);
                        self.wake
                            .get_or_insert_with(|| Wake::idle(armed_kind))
                            .take_over(kind, at, now, state.ticks, self.kit.config.tools.plans);
                    }
                    // The first drive runs it, so its goal is named here.
                    if let Some(kind) = crate::wake::planned_kind(&state.heartbeat) {
                        let at = state.next_heartbeat_ms;
                        self.name_tick(at.unwrap_or_else(|| now.as_millisecond()), kind)?;
                    }
                }
                let transcript = state.as_ref().map_or(&[][..], |state| &state.transcript);
                self.kit.untrusted.reset(transcript);
                colleague.reset(transcript);
                self.check_workspace(state.as_ref()).await;
            }
            Err(error) => {
                tracing::debug!(error = %format!("{error:#}"), "no state to read the marks from");
                // The first drive can start the run, and its first write
                // deletes each older snapshot.
                self.settle_workspace(crate::workspace_blobs::Known::default())
                    .await;
            }
        }
        Ok(())
    }

    async fn new_conversation(&mut self) -> Result<Response> {
        if let Some(approval) = self.waiting {
            return Ok(self.busy_response(approval));
        }
        let id = self.assistant().clone();
        // A due tick runs before the clear, so its news is in the state.
        self.drive_unasked(&id).await?;
        // With no run, there is no transcript to clear.
        if let Some(state) = sqlite::state(&self.rt, &id).await? {
            // The research of the old conversation outlives the clear.
            #[cfg(feature = "aletheia")]
            self.keep_research(&state.transcript);
            // So does its unread news.
            keep_news(&self.kit, &state.transcript);
            let key = format!("new-conversation:{}", state.segments);
            let op = AgentOp::Control(Control::ClearTranscript);
            sqlite::send(&mut self.rt, &id, &op, Some(&key))?;
            self.drive_unasked(&id).await?;
        }
        self.kit.untrusted.reset(&[]);
        self.kit.untrusted.colleague().reset(&[]);
        tracing::info!("the owner started a new conversation");
        Ok(Response::Cleared)
    }

    /// The workspace of the assistant at its head: the snapshot that the
    /// last finished op recorded. A tool call in flight is not in it.
    fn workspace(
        &self,
    ) -> impl Future<Output = Result<autumn_harvest_agent::Workspace>> + Send + 'static {
        // The query starts now, so the future holds no borrow of the daemon.
        let query = self.state();
        let store = crate::workspace_blobs::reader(
            crate::tools::workspace_for(&self.kit.db),
            self.kit.keys.workspace_codecs(),
        );
        let scope = autumn_harvest_agent::WorkspaceMount::agent_scope(self.assistant().as_str());
        async move {
            let head = query.await?.and_then(|state| state.workspace);
            crate::workspace_blobs::page(&store, &scope, head).await
        }
    }

    /// The files of the assistant workspace, by path.
    fn workspace_files(&self) -> impl Future<Output = Result<Response>> + Send + 'static {
        let workspace = self.workspace();
        async move {
            let files = workspace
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
    }

    /// One file of the assistant workspace.
    fn workspace_file(
        &self,
        path: String,
    ) -> impl Future<Output = Result<Response>> + Send + 'static {
        let workspace = self.workspace();
        async move {
            let workspace = workspace.await?;
            let Some(file) = workspace.get(&path) else {
                return Ok(Response::Error {
                    message: format!("the workspace has no file {path}"),
                });
            };
            Ok(Response::WorkspaceFile {
                bytes: u64::try_from(file.data.len()).unwrap_or(u64::MAX),
                text: shown_text(&file.data),
                path,
            })
        }
    }

    fn pairs(&self) -> Response {
        let mut entries = Vec::new();
        let channels = std::iter::once(CLI_CHANNEL).chain(Service::ALL.map(Service::name));
        for channel in channels {
            let Ok(id) = ChannelId::new(channel) else {
                continue;
            };
            for sender in self.routing.allowed(&id) {
                let source = if channel == CLI_CHANNEL {
                    "owner"
                } else if self.config_allowed.contains(sender) {
                    "config"
                } else {
                    "paired"
                };
                entries.push(PairEntry {
                    channel: channel.to_owned(),
                    sender: sender.to_string(),
                    source: source.to_owned(),
                });
            }
        }
        Response::Pairs { entries }
    }

    /// Whether an answer may go to the chat `channel` of `service`. It may
    /// not when each sender that the store knows there lost its access, as
    /// after an unpair or a change of `allowed` (ADR
    /// `an-answer-goes-to-its-asker`). The approver keeps its answers.
    fn may_answer(&self, service: Service, channel: &str) -> bool {
        let mut known = self
            .store
            .entries()
            .filter(|entry| entry.channel.as_str() == service.name() && entry.reply_to == channel)
            .peekable();
        known.peek().is_none()
            || known.any(|entry| {
                self.approver.is(&entry.sender)
                    || self
                        .routing
                        .allowed(&entry.channel)
                        .any(|sender| *sender == entry.sender)
            })
    }

    /// Takes a paired chat sender off its channel. A sender that the config
    /// file allows stays allowed. The answer of a request that waits then
    /// does not go to that sender.
    fn unpair(&mut self, sender: &str) -> Result<Response> {
        let Ok(sender) = SenderId::new(sender) else {
            return Ok(Response::Unpaired { removed: false });
        };
        let Some((service, _)) = Service::split_sender(sender.as_str()) else {
            return Ok(Response::Unpaired { removed: false });
        };
        let channel = ChannelId::new(service.name())?;
        let removed = self.store.unpair(&channel, &sender)?;
        if removed && !self.config_allowed.contains(&sender) {
            self.routing.revoke(&channel, &sender);
        }
        Ok(Response::Unpaired { removed })
    }

    /// Aims the engine timer at the next wake of the brief or the
    /// heartbeat, when it needs an arm. It returns the op key of the arm
    /// that the engine holds. The key names the wake and what the arm
    /// sets, so one arm is applied once ([`Self::apply_arm`]). It returns
    /// `None` when nothing needed an arm, or when the engine dropped it.
    ///
    /// With no plan, it checks once whether an earlier plan left the timer
    /// booked, and turns it off.
    ///
    /// # Errors
    ///
    /// Returns an error when the state does not read or the runtime does
    /// not take the op.
    pub async fn arm_wake(&mut self) -> Result<Option<String>> {
        let now = (self.clock)();
        let id = self.routing.assistant().clone();
        #[cfg(feature = "followups")]
        self.read_wakes(now)?;
        // A heartbeat and a reflection go by batch when the owner turned it
        // on (ADR `unhurried-turns-go-by-batch`).
        let unattended = self.unattended_model();
        let Some(wake) = self.wake.as_mut() else {
            if !std::mem::take(&mut self.disarm) {
                return Ok(None);
            }
            // The state query replays the run, so it runs once per plan.
            let booked = sqlite::state(&self.rt, &id)
                .await?
                .and_then(|state| state.next_heartbeat_ms);
            if booked.is_none() {
                return Ok(None);
            }
            let arm = crate::wake::off(now);
            tracing::info!("no brief and no heartbeat: the engine timer stops");
            return self.apply_arm(&id, arm).await;
        };
        // The state query replays the run, so it runs only after a wake and
        // before a first arm.
        let state = if wake.needs_ticks(now) {
            sqlite::state(&self.rt, &id).await?
        } else {
            None
        };
        // The wake holds `self` here, so the call reads the kit alone.
        #[cfg(feature = "aletheia")]
        if let Some(state) = &state {
            keep_research(&self.kit, &state.transcript);
        }
        // A tick ran. Keep its unread news outside the window.
        if let Some(state) = &state {
            keep_news(&self.kit, &state.transcript);
        }
        let ticks = state.as_ref().map_or(0, |state| state.ticks);
        // A tick ran, so its loads count (ADR `a-tick-asks-the-gate-too`).
        #[cfg(feature = "gate")]
        if let Some(state) = &state {
            context_gate::record_tick_loads(&self.kit, state, now);
        }
        // A tick ran: the booked wakes up to its time are done, and the
        // tick log gets a row.
        #[cfg(any(feature = "followups", feature = "self-debug"))]
        if let Some((due, kind, booked)) = wake.ran(now, ticks)
            && let Some(stores) = self.kit.stores.as_ref()
        {
            // The reflection ran, so its pass waits no more. The precheck
            // took it already when the tick asked.
            #[cfg(feature = "reflection")]
            if kind == crate::wake::Kind::Reflection {
                self.kit.pending_pass.take();
                // The Sprite is awake now, so the look for real cases adds
                // no wake.
                #[cfg(feature = "session-cases")]
                crate::session_cases::ask_for_look(stores)?;
            }
            // A tick ends the booked wakes only when its arm held one. A
            // reload can change `[tools] plans` while the tick runs, so the
            // arm decides, not the config.
            #[cfg(feature = "followups")]
            let finished = if booked {
                stores.finish_wakes(due.as_millisecond())?
            } else {
                0
            };
            // The plan holds a booked wake only with plans on.
            #[cfg(feature = "followups")]
            if self.kit.config.tools.plans {
                wake.set_followup(next_wake(stores)?, now);
            }
            // With no booked wakes, a tick ends none.
            #[cfg(not(feature = "followups"))]
            let finished = {
                let _ = booked;
                0
            };
            #[cfg(feature = "self-debug")]
            {
                #[cfg(any(feature = "heartbeat", feature = "followups"))]
                let skipped =
                    skip_reason(kind).filter(|_| self.kit.verdict.take_skipped() == Some(true));
                // With neither, no precheck skips a tick that the log names.
                #[cfg(not(any(feature = "heartbeat", feature = "followups")))]
                let skipped = None;
                let trace = tick_trace(self.live.traces(), state.as_ref());
                // A restart forgets the pass of a reflection, so the precheck
                // skips its tick. Only a trace says that the tick ran.
                #[cfg(feature = "reflection")]
                let lost =
                    kind == crate::wake::Kind::Reflection && wake.taken_over() && trace.is_none();
                #[cfg(not(feature = "reflection"))]
                let lost = false;
                if !lost {
                    log_tick(stores, (due, kind), now, skipped, finished, trace.as_ref())?;
                }
            }
            // Only the tick log reads the kind and the count.
            #[cfg(not(feature = "self-debug"))]
            let _ = (kind, finished);
        }
        // The tick reads the time of its wake (ADR 0065).
        #[cfg(feature = "clock")]
        wake.set_zone(
            self.kit
                .config
                .clock_on()
                .then(|| crate::clock::zone(&self.kit.config.memory.timezone)),
        );
        // A tick acts when the owner grants it anything beyond reads and
        // notes. The tick rule narrows it to the grants (ADR
        // `one-permission-model`).
        wake.set_actions(self.kit.config.unattended_acts());
        // The same flag keeps the notes of a tick and writes the memory.
        wake.set_keep_notes(keeps_notes(&self.kit.config));
        wake.set_unattended(unattended);
        let Some(arm) = wake.arm(now, ticks) else {
            return Ok(None);
        };
        tracing::info!(wake = %arm.key, "the next wake");
        self.apply_arm(&id, arm).await
    }

    /// Gives the next tick its goal (ADR `a-provider-call-says-why`): the
    /// name of its timer of `kind`, and the numbers of the booked wakes that
    /// are due by its time `at_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg_attr(
        not(feature = "followups"),
        expect(
            clippy::unnecessary_wraps,
            reason = "only a booked wake reads the store"
        )
    )]
    fn name_tick(&self, at_ms: i64, kind: crate::wake::Kind) -> Result<()> {
        // The precheck of a follow-up looks for wakes up to the same time.
        #[cfg(feature = "followups")]
        self.kit.tick_time.set(at_ms);
        #[cfg(feature = "followups")]
        let goal = match self.kit.stores.as_ref() {
            Some(stores) if kind == crate::wake::Kind::Followup => {
                let wakes = stores.pending_wakes()?;
                let due = wakes.iter().filter(|wake| wake.at_ms <= at_ms);
                crate::purpose::followup(&due.map(|wake| wake.id).collect::<Vec<_>>())
            }
            _ => String::from(kind.label()),
        };
        #[cfg(not(feature = "followups"))]
        let goal = {
            let _ = at_ms;
            String::from(kind.label())
        };
        self.kit.presence.goals.set_tick(goal);
        Ok(())
    }

    /// Sends `arm` and makes sure that the engine holds what it sets. It
    /// returns the key that the engine holds, or `None` when the engine
    /// dropped the arm.
    ///
    /// The engine drops a key that it has seen. That is right for a retry
    /// of an arm that the engine still holds. It is wrong when a later arm
    /// replaced it, for example a reflection on top of the next heartbeat.
    /// So on a drop the daemon reads the setting that the engine holds. When
    /// it differs, the arm goes out again under a key that names that
    /// setting. A second drop clears the arm of the plan and logs an error, so
    /// the next tick arms again and nobody reads the drop as an arm.
    ///
    /// # Errors
    ///
    /// Returns an error when the state does not read or the runtime does
    /// not take the op.
    async fn apply_arm(&mut self, id: &AgentId, arm: crate::wake::Arm) -> Result<Option<String>> {
        if let Some((at, kind)) = self.wake.as_ref().and_then(Wake::armed_at) {
            self.name_tick(at.as_millisecond(), kind)?;
        }
        if sqlite::send(&mut self.rt, id, &arm.op, Some(&arm.key))?.signal_delivered {
            return Ok(Some(arm.key));
        }
        let held = sqlite::state(&self.rt, id)
            .await?
            .map(|state| state.heartbeat)
            .unwrap_or_default();
        if arm.holds(&held) {
            tracing::debug!(wake = %arm.key, "the engine holds this wake already");
            return Ok(Some(arm.key));
        }
        let again = arm.over(&held);
        tracing::warn!(wake = %arm.key, retry = %again.key,
            "the engine dropped a wake that a later setting replaced, so it goes out again");
        if sqlite::send(&mut self.rt, id, &again.op, Some(&again.key))?.signal_delivered {
            return Ok(Some(again.key));
        }
        tracing::error!(wake = %again.key,
            "the engine dropped a wake twice and holds another setting: the next tick arms again");
        if let Some(wake) = self.wake.as_mut() {
            wake.forget_arm();
        }
        Ok(None)
    }

    /// Reads the next booked wake into the plan, when a wake tool changed
    /// the wakes, a reload made a new plan, or the daemon just started.
    /// With `[tools] plans` off, the plan holds no booked wake. The wakes
    /// stay in the store until the owner turns plans on again.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    #[cfg(feature = "followups")]
    fn read_wakes(&mut self, now: Timestamp) -> Result<()> {
        let links = &self.kit.wake_links;
        if !links
            .changed
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(());
        }
        let next = match self
            .kit
            .stores
            .as_ref()
            .filter(|_| self.kit.config.tools.plans)
        {
            Some(stores) => next_wake(stores)?,
            None => None,
        };
        if next.is_none() && self.wake.is_none() {
            return Ok(());
        }
        let armed_kind = Arc::clone(&self.kit.armed_kind);
        self.wake
            .get_or_insert_with(|| Wake::idle(armed_kind))
            .set_followup(next, now);
        Ok(())
    }

    /// A build without skills: the listing is off, and an action fails.
    #[cfg(not(feature = "skills"))]
    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_value,
        reason = "the skills build reads the daemon and takes the request, and the router calls both the same way"
    )]
    fn skills_request(&self, request: Request) -> std::future::Ready<Result<Response>> {
        let message = crate::features::missing("skills", "skills");
        std::future::ready(Ok(
            if matches!(request, Request::Skills | Request::SkillConsolidation) {
                Response::Off { message }
            } else {
                Response::Error { message }
            },
        ))
    }

    /// Plans one reflection when a consolidation pass completed that no
    /// reflection saw yet (ADR 0022). It looks at most once a minute. Each
    /// pass counts once, also across a restart: `memory.db` keeps its key.
    ///
    /// A full block plans a clean-up in the same tick (ADR
    /// `memory-makes-room`). With a new pass, the clean-up goes into the
    /// prompt of its reflection.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime or the store cannot read.
    #[cfg(feature = "reflection")]
    async fn notice_passes(&mut self) -> Result<()> {
        let config = &self.kit.config;
        let reflect = config.memory.enabled && config.memory.reflect && config.tools.plans;
        if !(reflect || cleanup_on(config)) {
            return Ok(());
        }
        // A tick that ran in the drive before this look marks its keys now.
        self.mark_ran()?;
        let now = (self.clock)();
        if self
            .passes_seen
            .is_some_and(|seen| now - seen < PASS_LOOK_EVERY)
        {
            return Ok(());
        }
        self.passes_seen = Some(now);
        let Some(stores) = self.kit.stores.clone() else {
            return Ok(());
        };
        self.note_failed_passes(&stores, now)?;
        let Unseen { passes, keys } = self.unseen_passes(&stores, now)?;
        // The listing is newest first. One reflection covers them all.
        let newest = passes.first().map(|pass| pass.exec.clone());
        // A clean-up that waits for its tick stays in the next plan.
        #[cfg(feature = "memory-cleanup")]
        let fresh = self.room(&passes, &stores).await?;
        #[cfg(feature = "memory-cleanup")]
        let room = fresh.or_else(|| {
            newest
                .as_ref()
                .and_then(|_| self.planned_waits().and_then(|planned| planned.room))
        });
        #[cfg(not(feature = "memory-cleanup"))]
        let room: Option<Room> = None;
        // The state query replays the run, so it needs a pass with facts and
        // a tool for a skill.
        let runs = if reflect && self.kit.config.refine.is_some() && learned(&passes) {
            let state = sqlite::state(&self.rt, self.routing.assistant()).await;
            runs_behind(&passes, state)
        } else {
            Vec::new()
        };
        let reflection = if reflect {
            crate::reflection::prompt_with(
                &passes,
                &runs,
                room.as_ref().map(|room| room.inside.as_str()),
                self.kit.config.refine.is_some(),
            )
        } else {
            None
        };
        let reflects = reflection.is_some();
        // Only a clean-up may write the memory blocks.
        let (pass, prompt) = match (reflection, room.as_ref(), newest) {
            (Some(prompt), _, Some(pass)) => (pass, prompt),
            (_, Some(room), newest) => (
                newest.unwrap_or_else(|| room.key.clone()),
                room.alone.clone(),
            ),
            (_, None, Some(_)) if reflect => {
                // Nothing was learned. The tick log says so, with no model call.
                #[cfg(feature = "self-debug")]
                stores.record_tick(&littleguy_stores::tick_log::Tick {
                    kind: String::from("reflection"),
                    due_ms: now.as_millisecond(),
                    seen_ms: now.as_millisecond(),
                    outcome: crate::reflection::skipped(&passes),
                })?;
                crate::telemetry::metrics::reflection("nothing_learned");
                return mark_all(&stores, &keys);
            }
            _ => return mark_all(&stores, &keys),
        };
        if reflects {
            let facts = passes.iter().map(|pass| pass.facts.len()).sum();
            crate::telemetry::reflection_planned(passes.len(), facts, runs.len());
        }
        tracing::info!(%pass, passes = passes.len(), long_runs = runs.len(),
            "the assistant reflects on its memory");
        self.plan(Planned {
            pass,
            prompt,
            room,
            keys,
            reflects,
        });
        Ok(())
    }

    /// The runs of the consolidation workflow since the look-back of `now`
    /// that ended in `state`, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read.
    #[cfg(feature = "reflection")]
    fn passes_in(&self, state: &str, now: Timestamp) -> Result<Vec<String>> {
        // One state for each list: the engine seeks one state on its index,
        // and walks the table for more.
        let filter = autumn_harvest_sqlite::ExecutionFilter {
            workflow_name: Some(String::from(
                autumn_harvest_agent::consolidate::CONSOLIDATE_WORKFLOW_NAME,
            )),
            states: vec![String::from(state)],
            started_after: Some(now - PASS_LOOK_BACK),
            limit: Some(10),
            ..autumn_harvest_sqlite::ExecutionFilter::default()
        };
        Ok(self
            .rt
            .list_executions(&filter)?
            .executions
            .into_iter()
            .filter_map(|pass| match pass.exec_id {
                autumn_harvest_sqlite::Stored::Value(id) => Some(id),
                _ => None,
            })
            .collect())
    }

    /// Logs each pass that failed, once. It wrote no fact and marked no
    /// episode, so no reflection follows and the next pass reads them.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime or the store cannot read.
    #[cfg(feature = "reflection")]
    fn note_failed_passes(&self, stores: &SqliteStores, now: Timestamp) -> Result<()> {
        for id in self.passes_in("FAILED", now)? {
            let key = format!("{}{id}", crate::wake::REFLECT_KEY);
            if stores.was_sent(&key)? {
                continue;
            }
            let error = crate::reflection::failure_of(&self.rt, &id);
            tracing::warn!(pass = %id, %error,
                "a consolidation pass failed, so its episodes wait for the next pass and no reflection follows");
            #[cfg(feature = "self-debug")]
            stores.record_tick(&littleguy_stores::tick_log::Tick {
                kind: String::from("reflection"),
                due_ms: now.as_millisecond(),
                seen_ms: now.as_millisecond(),
                outcome: String::from(crate::reflection::FAILED),
            })?;
            crate::telemetry::metrics::reflection("pass_failed");
            stores.mark_sent(&key)?;
        }
        Ok(())
    }

    /// The passes that completed and that no reflection covered. A planned
    /// reflection that waits covers its passes. With a pass that it does
    /// not cover, the next plan covers them all, so it replaces the plan
    /// that waits and loses no fact.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime or the store cannot read.
    #[cfg(feature = "reflection")]
    fn unseen_passes(&self, stores: &SqliteStores, now: Timestamp) -> Result<Unseen> {
        let mut open = Vec::new();
        for id in self.passes_in("COMPLETED", now)? {
            let key = format!("{}{id}", crate::wake::REFLECT_KEY);
            if !stores.was_sent(&key)? {
                open.push((id, key));
            }
        }
        let waits = self.planned_waits().map_or_else(Vec::new, |plan| plan.keys);
        let mut unseen = Unseen::default();
        let mut fresh = false;
        for (id, key) in open {
            // A pass that does not read keeps its place, so a busy database
            // loses no reflection. It is not fresh, so it moves no plan.
            let done = match crate::reflection::read_pass(&self.rt, &id) {
                Ok(done) => done,
                Err(error) => {
                    tracing::warn!(pass = %id, error = %format!("{error:#}"),
                        "a consolidation pass does not read, so a later look tries again");
                    continue;
                }
            };
            fresh |= !waits.contains(&key);
            unseen.passes.push(done);
            unseen.keys.push(key);
        }
        if !fresh {
            return Ok(Unseen::default());
        }
        for done in &unseen.passes {
            if !done.marked && done.episodes > 0 {
                tracing::warn!(pass = %done.exec, stop = %done.stop, episodes = done.episodes,
                    "a consolidation pass ended without a mark, so its episodes wait for the next pass");
            } else if done.facts.is_empty() {
                tracing::warn!(pass = %done.exec, stop = %done.stop, episodes = done.episodes,
                    "a consolidation pass sent no facts, so no reflection follows");
            }
        }
        Ok(unseen)
    }

    /// Plans `planned` as the next wake.
    #[cfg(feature = "reflection")]
    fn plan(&mut self, planned: Planned) {
        let armed_kind = Arc::clone(&self.kit.armed_kind);
        self.wake
            .get_or_insert_with(|| Wake::idle(armed_kind))
            .reflect_with(
                &planned.pass,
                &planned.prompt,
                &self.kit.pending_pass,
                planned.room.is_some(),
            );
        self.planned = Some(planned);
    }

    /// Marks the passes and the clean-up of the planned tick, once it ran.
    /// The daemon calls it in the same tick as the drive that ran it, so a
    /// restart plans no tick that ran. A restart before the tick forgets
    /// the plan and no key, so the next look plans it again.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write. The plan then stays,
    /// so the next call marks its keys.
    #[cfg(feature = "reflection")]
    fn mark_ran(&mut self) -> Result<()> {
        let Some(stores) = self.kit.stores.as_ref() else {
            return Ok(());
        };
        let pending = &self.kit.pending_pass;
        let Some(planned) = self
            .planned
            .as_ref()
            .filter(|planned| !pending.is(&planned.pass))
        else {
            return Ok(());
        };
        mark_all(stores, &planned.keys)?;
        if let Some(room) = &planned.room {
            stores.mark_sent(&room.key)?;
            if let Some(bare) = &room.bare {
                stores.mark_sent(bare)?;
            }
        }
        if planned.reflects {
            crate::telemetry::metrics::reflection("ran");
        }
        self.planned = None;
        Ok(())
    }

    /// The reflection that the daemon planned and that did not run yet.
    #[cfg(feature = "reflection")]
    fn planned_waits(&self) -> Option<Planned> {
        self.planned
            .clone()
            .filter(|planned| self.kit.pending_pass.is(&planned.pass))
    }

    /// The clean-up of each block that needs room after `passes`, once for
    /// each state of the blocks (ADR `memory-makes-room`). `None` when no
    /// block needs room, the clean-up is off, or it ran for this state. A
    /// block whose last clean-up waits for the owner gets none.
    ///
    /// # Errors
    ///
    /// Returns an error when a store cannot read or write.
    #[cfg(feature = "memory-cleanup")]
    async fn room(
        &mut self,
        passes: &[crate::reflection::Pass],
        stores: &SqliteStores,
    ) -> Result<Option<Room>> {
        let config = &self.kit.config;
        // A planned reflection takes the next tick. The clean-up waits.
        if !cleanup_on(config) || (passes.is_empty() && self.kit.pending_pass.waits()) {
            return Ok(None);
        }
        let Some(memory) = self.memory_store() else {
            return Ok(None);
        };
        let scope = autumn_harvest_agent::memory::MemoryScope::new(format!(
            "agent:{ASSISTANT_KIND}/{}",
            config.owner.as_str()
        ));
        let context = crate::cleanup::context_of(config, self.kit.window);
        let notes = cfg!(feature = "notes") && config.tools.files;
        let sizes = config.memory.block_sizes();
        let mut blocks = memory.load(&scope).await?;
        // A block that the owner made smaller keeps its old size until a
        // clean-up frees room. Then it shrinks to the owner size, or to its
        // entries when they use more.
        if crate::cleanup::can_shrink(&blocks, &sizes) {
            self.shrink(&sizes).await;
            blocks = memory.load(&scope).await?;
        }
        let mut refusals = Vec::new();
        let mut refused_by = Vec::new();
        for pass in passes.iter().filter(|pass| pass.refused > 0) {
            refused_by.push(pass.exec.clone());
            refusals.extend(pass.refusals.iter().cloned());
            // A pass writes its facts into the `memory` block.
            if pass.refusals.is_empty() {
                refusals.push(String::from("memory block \"memory\" is full"));
            }
        }
        let mut due = crate::cleanup::due(&blocks, &refusals, context, &sizes);
        if due.is_empty() {
            return Ok(None);
        }
        let labelled = crate::cleanup::labelled(&blocks);
        // The edits of the last clean-up can still wait for the owner. Their
        // block gets no other clean-up until the owner decides on them. A
        // build without the held list cannot decide or expire them, so an
        // edit from an earlier build holds nothing back.
        let waiting = if cfg!(feature = "held-memory") {
            stores.held_waiting()?
        } else {
            Vec::new()
        };
        blocks.retain(|block| !crate::cleanup::waits_for_owner(block, &scope, &waiting));
        due.retain(|due| blocks.iter().any(|block| block.label == due.label));
        if due.is_empty() {
            return Ok(None);
        }
        let key = crate::cleanup::key(&due, &blocks, &refused_by, &sizes);
        if stores.was_sent(&key)? {
            return Ok(None);
        }
        // A later look with no refused pass sees this state again. Once
        // the clean-up ran, that look plans no second one.
        let bare = crate::cleanup::due(&blocks, &[], context, &sizes);
        let bare = (!bare.is_empty()).then(|| crate::cleanup::key(&bare, &blocks, &[], &sizes));
        let names: Vec<&str> = due.iter().map(|block| block.label.as_str()).collect();
        tracing::info!(blocks = ?names, "a memory block needs room: a clean-up follows");
        Ok(Some(Room {
            key,
            bare,
            inside: crate::cleanup::section(&due, notes, labelled, false),
            alone: crate::cleanup::section(&due, notes, labelled, true),
        }))
    }

    /// Gives each stored block the size of `sizes`, or the size of its
    /// entries when they use more. The resize ends before the call returns.
    /// A failed resize only logs, so the look still plans its reflection.
    /// The next look tries again.
    #[cfg(feature = "memory-cleanup")]
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the job loop future must be Send, and the daemon is not Sync"
    )]
    #[cfg_attr(
        not(feature = "aletheia"),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            reason = "only AletheiaDB resizes in an async call"
        )
    )]
    async fn shrink(&mut self, sizes: &[(&str, usize)]) {
        if let Some(stores) = &self.kit.stores
            && let Err(error) = stores.set_limits(sizes)
        {
            tracing::warn!(%error, "a memory block did not shrink to the owner size");
        }
        #[cfg(feature = "aletheia")]
        if let Some(aletheia) = &self.kit.aletheia
            && let Err(error) = aletheia.set_limits(sizes).await
        {
            tracing::warn!(%error, "a memory block did not shrink to the owner size");
        }
    }

    /// The store of the memory blocks, as the harness has it: AletheiaDB
    /// when it opened, the SQLite stores when it is off. `None` when the
    /// memory is down.
    #[cfg(feature = "memory-cleanup")]
    fn memory_store(&self) -> Option<Arc<dyn autumn_harvest_agent::memory::MemoryStore>> {
        #[cfg(feature = "aletheia")]
        {
            if self.kit.memory_down.is_some() {
                return None;
            }
            if let Some(aletheia) = &self.kit.aletheia {
                return Some(Arc::clone(aletheia) as _);
            }
        }
        self.kit.stores.clone().map(|stores| stores as _)
    }

    /// The time of the next wake of the runtime, in epoch milliseconds. A
    /// failed read logs and gives none, so a hook still answers.
    #[must_use]
    pub fn next_wake_ms(&self) -> Option<i64> {
        self.next_wake(self.commit_count()).unwrap_or_else(|error| {
            tracing::warn!(error = %error, "the next wake could not be read");
            None
        })
    }

    /// The time of the next wake of the runtime, in epoch milliseconds.
    /// `count` is the commit count that the caller read before this call.
    /// With no commit since the kept read and no kept wake due, the kept
    /// wake answers (ADR `a-quiet-tick-reads-its-wake-once`).
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read its wakes.
    fn next_wake(&self, count: Option<i64>) -> autumn_harvest_sqlite::SqliteResult<Option<i64>> {
        let mut kept = self
            .woke
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        KeptWake::or_read(&mut kept, count, &self.clock, || {
            #[cfg(test)]
            self.wake_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.rt.next_wake_at()
        })
    }

    /// When the daemon needs a tick next, in epoch milliseconds: the next
    /// wake of the runtime, or the next try of a kept answer (ADR
    /// `a-lost-answer-goes-out-again`), whichever is first.
    fn next_tick_ms(&self) -> Option<i64> {
        earlier(self.next_wake_ms(), self.next_answer_ms())
    }

    /// The kind of the wake at `next_ms`, when the armed wake is due then
    /// (ADR `the-next-wake-names-its-kind`). Another timer of the engine,
    /// such as a schedule slot, has no kind here.
    ///
    /// The engine books its timer from its own clock, a moment after the
    /// arm, so its time can trail the armed time. A trail up to
    /// [`KIND_SLACK_MS`] still names the armed wake. A timer before the
    /// armed time is another timer, such as the consolidation schedule,
    /// so it has no kind.
    fn next_wake_kind(&self, next_ms: Option<i64>) -> Option<&'static str> {
        let next_ms = next_ms?;
        self.wake
            .as_ref()?
            .armed_at()
            .filter(|(at, _)| trails(at.as_millisecond(), next_ms))
            .map(|(_, kind)| kind.label())
    }

    /// The time of the armed heartbeat, in epoch milliseconds, when the
    /// engine timer aims at one (ADR `the-owner-looks-ahead`).
    #[cfg(all(feature = "ahead", feature = "heartbeat"))]
    fn armed_beat_ms(&self) -> Option<i64> {
        self.wake
            .as_ref()?
            .armed_at()
            .filter(|(_, kind)| *kind == crate::wake::Kind::Heartbeat)
            .map(|(at, _)| at.as_millisecond())
    }

    /// No heartbeat is armed in a build without the heartbeat.
    #[cfg(all(feature = "ahead", not(feature = "heartbeat")))]
    #[expect(clippy::unused_self, reason = "the build with the list reads the plan")]
    const fn armed_beat_ms(&self) -> Option<i64> {
        None
    }

    /// What waits for the owner, as counts for a hook answer (ADR 0057). A
    /// daemon with no stores has none. A failed read logs and gives none,
    /// so a hook still answers.
    #[must_use]
    pub fn waiting(&self) -> Option<littleguy_stores::waiting::Waiting> {
        waiting_in(self.kit.stores.as_deref()?, self.waiting_kinds())
    }

    /// The kinds of council drafts that the waiting counts name.
    #[cfg_attr(
        not(feature = "council"),
        expect(
            clippy::unused_self,
            reason = "only the council config names the kinds"
        )
    )]
    fn waiting_kinds(&self) -> littleguy_stores::waiting::CouncilKinds {
        #[cfg(feature = "council")]
        let kinds = self.kit.config.council.as_ref().map_or_else(
            littleguy_stores::waiting::CouncilKinds::default,
            |council| {
                council::kinds(
                    council,
                    self.skills_dir().is_some(),
                    self.has_scripts(),
                    self.vets_scripts(),
                )
            },
        );
        #[cfg(not(feature = "council"))]
        let kinds = littleguy_stores::waiting::CouncilKinds::default();
        kinds
    }

    /// What a hook answer says about this daemon.
    #[must_use]
    pub fn hook_status(&self) -> HookStatus {
        let next_wake_ms = self.next_tick_ms();
        // A side thread can need a tick first. That wake has no kind.
        #[cfg(feature = "subthreads")]
        let next_wake_ms = earlier(
            next_wake_ms,
            self.reads
                .threads()
                .and_then(|threads| threads.next_wake_ms()),
        );
        HookStatus {
            next_wake_kind: self.next_wake_kind(next_wake_ms),
            next_wake_ms,
            waiting: self.waiting(),
        }
    }

    /// Books a fleet wake that is due now (M5.7). The next tick arms it.
    ///
    /// # Errors
    ///
    /// Returns an error when this build or config keeps no wakes, the store
    /// refuses the wake, or the store fails.
    #[cfg(feature = "followups")]
    pub fn book_fleet_wake(&self, key: &str, note: &str) -> Result<()> {
        let Some(stores) = self
            .kit
            .stores
            .as_ref()
            .filter(|_| self.kit.config.tools.plans)
        else {
            bail!("fleet wakes need `[tools] plans`, where the wakes live");
        };
        self.book_due_wake(stores, &format!("fleet:{key}"), note)
    }

    /// Books a wake that is due now in `stores` under `key`. The next tick
    /// arms it.
    #[cfg(feature = "followups")]
    fn book_due_wake(&self, stores: &SqliteStores, key: &str, note: &str) -> Result<()> {
        let now = (self.clock)().as_millisecond();
        stores.add_due_wake(key, note, now)?;
        self.kit
            .wake_links
            .changed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// A build without follow-ups keeps no wakes.
    ///
    /// # Errors
    ///
    /// Always: this build has no follow-ups.
    #[cfg(not(feature = "followups"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with follow-ups reads the daemon"
    )]
    pub fn book_fleet_wake(&self, _key: &str, _note: &str) -> Result<()> {
        bail!("this build has no follow-ups, so it keeps no fleet wakes")
    }

    /// Whether the tick polls every run before it drives the assistant.
    ///
    /// A poll fires each due schedule and drives each running run one
    /// cycle. A cycle replays the whole history of its run, so a cycle of
    /// the assistant costs more as the conversation grows. The tick drives
    /// the assistant until it blocks anyway. So the poll adds work only
    /// when another run is running, or when a wake is due: a schedule
    /// slot, a timer, a retry or a deadline.
    ///
    /// Only a commit starts or ends a run. So the check keeps its list with
    /// the commit count, and lists again only after a commit (ADR
    /// `a-quiet-tick-replays-nothing`). The wakes depend on the clock, so
    /// the check reads them each time.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read its runs or its wakes.
    fn poll_plan(&mut self) -> Result<Poll> {
        // The count comes before the list. A commit after it moves the
        // count, so the next check lists again.
        let count = self.commit_count();
        let kept = self
            .listed
            .filter(|listed| !littleguy_core::quiet::relists(listed.count, count));
        let listed = if let Some(listed) = kept {
            listed
        } else {
            #[cfg(test)]
            {
                self.idle_lists += 1;
            }
            let listed = self.list_runs(count)?;
            self.listed = Some(listed);
            listed
        };
        if listed.others {
            return Ok(Poll::Needed);
        }
        let now = (self.clock)().as_millisecond();
        if self.next_wake(count)?.is_some_and(|at| at <= now) {
            return Ok(Poll::Needed);
        }
        Ok(Poll::Idle(listed.run))
    }

    /// Lists the running runs for the idle check, with the commit count
    /// `count` that the caller read before the list.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read its runs.
    fn list_runs(&self, count: Option<i64>) -> Result<Listed> {
        let running = autumn_harvest_sqlite::ExecutionFilter::new()
            .state("RUNNING")
            .limit(2);
        let page = self.rt.list_executions(&running)?;
        let assistant = self.routing.assistant().as_str();
        let others = page.next.is_some()
            || page.executions.iter().any(|run| {
                run.workflow_name.value().map(String::as_str)
                    != Some(autumn_harvest_agent::AGENT_WORKFLOW_NAME)
                    || run.workflow_id.value().map(String::as_str) != Some(assistant)
            });
        // Every run in the list is the assistant. The list reads the newest
        // run first, as `sqlite::current_run` does, so the first is the run
        // that a drive would find.
        let run = page
            .executions
            .iter()
            .find_map(autumn_harvest_sqlite::ExecutionSummary::execution_id);
        Ok(Listed { count, others, run })
    }

    /// Drives the run `run` of an idle tick until it blocks, unless the
    /// tick may reuse the wait of its last drive (ADR
    /// `a-quiet-tick-replays-nothing`).
    ///
    /// A drive replays the whole history of the run. A blocked run that
    /// nothing changed blocks again in the same place, so a quiet tick
    /// replays nothing. A commit of any connection, a wake that fell due
    /// or another run leads to a drive. A count that fails leads to a
    /// drive too.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read its wakes or drive
    /// the run.
    async fn idle_drive(&mut self, run: Option<ExecutionId>) -> Result<Option<RunState>> {
        let Some(exec) = run else {
            self.quiet = None;
            return Ok(None);
        };
        let before = self.commit_count();
        if let (Some(quiet), Some(before)) = (&mut self.quiet, before) {
            let now = (self.clock)().as_millisecond();
            // The wake since the drive keeps as the wake of the check does
            // (ADR `a-quiet-tick-reads-its-wake-once`).
            let (rt, started) = (&self.rt, quiet.started);
            #[cfg(test)]
            let reads = &self.wake_reads;
            let due = KeptWake::or_read(&mut quiet.woke, Some(before), &self.clock, || {
                #[cfg(test)]
                reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                rt.next_wake_since(started)
            })?
            .is_some_and(|at| at <= now);
            if littleguy_core::quiet::reuses(quiet.exec == exec, quiet.count, before, due) {
                return Ok(Some(quiet.wait.state()));
            }
        }
        self.quiet = None;
        let started = (self.clock)().as_millisecond();
        #[cfg(test)]
        {
            self.idle_drives += 1;
        }
        let state = busy::drive_run(&mut self.rt, &self.kit.runtime, Some(exec)).await?;
        let after = self.commit_count();
        let wait = state.as_ref().and_then(Wait::of);
        if let (Some(wait), Some(before), Some(after)) = (wait, before, after)
            && littleguy_core::quiet::keeps(true, before, after)
        {
            self.quiet = Some(Quiet {
                exec,
                count: after,
                started,
                wait,
                woke: None,
            });
        }
        Ok(state)
    }

    /// The commit count of the runtime database, or `None` when it cannot
    /// be read. A tick without a count drives.
    fn commit_count(&self) -> Option<i64> {
        self.commits
            .count()
            .inspect_err(|error| tracing::debug!(%error, "the commit count failed"))
            .ok()
    }

    /// Drives the assistant until it blocks, so a due timer fires. Then it
    /// arms the next brief slot.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot drive the run.
    pub async fn tick(&mut self) -> Result<()> {
        let ticked = Box::pin(self.tick_runs()).await;
        // A failed step stops the tick before its release. The kept answers
        // still go, so a broken run does not hold them.
        if ticked.is_err() {
            self.live.rests();
            self.send_kept_answers().await;
        }
        ticked
    }

    /// The steps of [`Self::tick`].
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot drive the run.
    async fn tick_runs(&mut self) -> Result<()> {
        self.know_marks().await?;
        #[cfg(feature = "council")]
        let started = (self.clock)();
        // A new profile reaches the run before a tick.
        self.reload_profile().await?;
        // A poll fires each due schedule, such as the nightly consolidation,
        // and drives every run once. The drive below drives the assistant
        // anyway, so the tick polls only when the poll has more to do.
        // An idle tick knows the run of the assistant from its check. A
        // second lookup lists the runs again for the same run.
        let id = self.routing.assistant().clone();
        let first = match self.poll_plan()? {
            Poll::Needed => {
                self.rt.poll_once().await?;
                self.drive_unasked(&id).await?
            }
            Poll::Idle(run) => {
                let run = self.idle_drive(run).await;
                self.driven(&id, run, false).await?
            }
        };
        // A consolidation pass that just ended plans a reflection.
        #[cfg(feature = "reflection")]
        self.notice_passes().await?;
        // A change to the skills folder reaches the overlay.
        #[cfg(feature = "skills")]
        self.sync_skills().await;
        // The arm comes after the drive, so a due brief tick runs first. A
        // second drive books the armed tick at once.
        let run = if self.arm_wake().await?.is_some() {
            self.drive_unasked(&id).await?
        } else {
            first
        };
        // A clean-up that this drive ran marks its keys before a restart
        // can forget it.
        #[cfg(feature = "reflection")]
        self.mark_ran()?;
        // A wait can start or end without a message: a brief tick asks, or
        // a deadline passes.
        self.settle(run.as_ref(), None).await?;
        // A call that waits for a connect goes on once the owner connects
        // (ADR `a-call-waits-for-a-connect`).
        self.answer_connect().await;
        // The release sends the kept answers first.
        self.release_held().await;
        // The proposals of the ops of this tick get their marks, and then
        // the council decides one that is clean.
        #[cfg(feature = "council")]
        {
            // A load decodes the whole transcript, and each tick would pay
            // for it. So the tick loads the state only when a mark reads it.
            let state = if self.marks_need_state() {
                sqlite::state(&self.rt, self.routing.assistant()).await?
            } else {
                None
            };
            self.mark_proposals(started, state.as_ref())?;
            self.council_turn().await?;
        }
        // A failed purge leaves the runs for the next tick. The tick goes on.
        if let Err(error) = self.purge((self.clock)()) {
            tracing::warn!(error = %format!("{error:#}"), "the purge of the ended runs failed");
        }
        self.expire_held((self.clock)());
        #[cfg(feature = "fact-conflicts")]
        self.check_conflicts((self.clock)());
        Ok(())
    }
}

/// What an idle tick does before it drives the assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Poll {
    /// Another run runs or a wake is due, so the tick polls every run.
    Needed,
    /// Only the assistant runs, if anything: its run, as the check found it.
    Idle(Option<ExecutionId>),
}

/// The runs that an idle check listed, kept with the commit count of the
/// runtime database before the list (ADR `a-quiet-tick-replays-nothing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Listed {
    /// The commit count before the list, or `None` when the read failed.
    count: Option<i64>,
    /// Whether a run other than the assistant runs.
    others: bool,
    /// The run of the assistant, when only the assistant runs.
    run: Option<ExecutionId>,
}

/// The wait that an idle drive ended in, kept with the commit count of the
/// runtime database after that drive (ADR `a-quiet-tick-replays-nothing`).
#[derive(Debug)]
struct Quiet {
    /// The run that the drive drove.
    exec: ExecutionId,
    /// The commit count before and after the drive.
    count: i64,
    /// When the drive started, in epoch milliseconds. A wake after it is
    /// one that the drive did not see.
    started: i64,
    /// The wait that the drive ended in.
    wait: Wait,
    /// The wake since the start of the drive, as the last quiet tick read
    /// it (ADR `a-quiet-tick-reads-its-wake-once`).
    woke: Option<KeptWake>,
}

/// A wake read of the runtime, kept with the commit count before it and
/// the time after it (ADR `a-quiet-tick-reads-its-wake-once`).
///
/// With no commit, the database is the same. A later read then only drops
/// a backoff that ended, so a wake that has not fallen due stays the
/// wake. The kept wake answers until a commit, until it falls due, or
/// until the clock goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeptWake {
    /// The commit count before the read.
    count: i64,
    /// The time after the read, in epoch milliseconds.
    read: i64,
    /// The wake that the read gave, or `None` for no wake.
    wake: Option<i64>,
}

impl KeptWake {
    /// The wake in `kept` when the tick may answer with it, or else the
    /// wake that `read` gives, which `kept` then keeps. `count` is the
    /// commit count that the caller read before this call. A count that
    /// failed keeps nothing.
    ///
    /// # Errors
    ///
    /// Returns the error of `read`, and keeps nothing.
    fn or_read<E>(
        kept: &mut Option<Self>,
        count: Option<i64>,
        clock: &Clock,
        read: impl FnOnce() -> Result<Option<i64>, E>,
    ) -> Result<Option<i64>, E> {
        let at = clock().as_millisecond();
        if let Some(held) = *kept
            && !littleguy_core::quiet::rereads(Some(held.count), count, held.read, held.wake, at)
        {
            return Ok(held.wake);
        }
        *kept = None;
        let wake = read()?;
        *kept = count.map(|count| Self {
            count,
            read: clock().as_millisecond(),
            wake,
        });
        Ok(wake)
    }
}

/// A wait that an idle tick may reuse: on a signal or on a timer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wait {
    /// The run waits on the signal of this name.
    Signal(String),
    /// The run waits on a timer.
    Timer,
}

impl Wait {
    /// The wait of `state`, when it is one that a tick may reuse.
    fn of(state: &RunState) -> Option<Self> {
        match state {
            RunState::WaitingSignal(name) => Some(Self::Signal(name.clone())),
            RunState::WaitingTimer => Some(Self::Timer),
            _ => None,
        }
    }

    /// The outcome that a drive returns for this wait.
    fn state(&self) -> RunState {
        match self {
            Self::Signal(name) => RunState::WaitingSignal(name.clone()),
            Self::Timer => RunState::WaitingTimer,
        }
    }
}

/// Handles one OAuth request of the owner.
#[cfg(feature = "oauth")]
async fn oauth_request(connections: Option<&Connections>, request: Request) -> Result<Response> {
    let Some(connections) = connections else {
        let message = String::from(crate::oauth::NO_CONNECTIONS);
        // A listing is off. An action on a connection fails.
        return Ok(if matches!(request, Request::Connections) {
            Response::Off { message }
        } else {
            Response::Error { message }
        });
    };
    Ok(match request {
        Request::Connect { integration } => Response::ConnectLink {
            link: connections.connect(&integration).await?,
        },
        Request::Disconnect {
            integration,
            connection,
        } => Response::Disconnected {
            removed: connections.disconnect(&integration, &connection).await?,
        },
        _ => crate::oauth::listing(Some(&connections.lister())).await?,
    })
}

/// Builds the inbound message of one socket chat request.
fn cli_inbound(uid: u32, message_id: String, text: String) -> Result<Inbound> {
    Ok(Inbound {
        channel: ChannelId::new(CLI_CHANNEL)?,
        sender: cli_sender(uid)?,
        message_id: MessageId::new(message_id).context("bad message id")?,
        text,
    })
}

/// Binds the private socket at `path`.
///
/// A socket file that no daemon answers on is stale, and is removed. A live
/// one is an error. Only the owner connects (see [`local`]).
///
/// # Errors
///
/// Returns an error when another daemon answers on `path`, or the bind fails.
pub async fn bind(path: &Path) -> Result<local::Listener> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::paths::private_folder(parent)?;
    }
    if local::connect(path).await.is_ok() {
        bail!("a daemon already answers on {}", path.display());
    }
    local::bind(path)
}

/// One piece of work for the runtime task.
#[cfg_attr(
    not(any(feature = "discord", feature = "slack", feature = "chat-relay")),
    expect(
        dead_code,
        reason = "a build without a chat service has no chat to feed it"
    )
)]
enum Job {
    /// A request from the local socket.
    Socket {
        uid: u32,
        request: Request,
        reply: oneshot::Sender<Response>,
    },
    /// A direct message on a chat service. `relayed` says that zerg
    /// brought it and keeps it until lg answers.
    Chat {
        service: Service,
        message: DmMessage,
        relayed: bool,
        reply: oneshot::Sender<Result<Option<Outgoing>, ChatFailure>>,
    },
    /// A chat reply went out.
    Delivered {
        sender: SenderId,
        reply_to: String,
        message_id: String,
    },
    /// The cursors of `service` to read the missed history from.
    Cursors {
        service: Service,
        reply: oneshot::Sender<Vec<Cursor>>,
    },
    /// A batch of the camel routes.
    #[cfg(feature = "camel")]
    Camel(crate::camel::Apply),
    /// One message of a camel reply route, which waits for its answer.
    #[cfg(feature = "camel")]
    Ask(crate::camel::Ask),
    /// A press of an approval button.
    Press {
        press: Press,
        reply: oneshot::Sender<gate::PressAnswer>,
    },
    /// A tick from outside, such as a hook that wakes a sleeping host. The
    /// answer comes once the runs block, so the caller holds the host
    /// awake while they work.
    Tick {
        reply: watch::Sender<Option<Ticked>>,
    },
    /// The next wake and the waiting counts, for a hook answer.
    Status { reply: oneshot::Sender<HookStatus> },
    /// A wake that the fleet control plane booked is due (M5.7). The daemon
    /// books it as a wake due now. The hook then ticks.
    FleetWake {
        key: String,
        note: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

impl Job {
    /// The kind of the job, as its span names it.
    const fn kind(&self) -> &'static str {
        match self {
            Self::Socket { .. } => "socket",
            Self::Chat { .. } => "chat",
            Self::Delivered { .. } => "delivered",
            Self::Cursors { .. } => "cursors",
            #[cfg(feature = "camel")]
            Self::Camel(_) => "camel",
            #[cfg(feature = "camel")]
            Self::Ask(_) => "camel_ask",
            Self::Press { .. } => "press",
            Self::Tick { .. } => "tick",
            Self::Status { .. } => "status",
            Self::FleetWake { .. } => "fleet_wake",
        }
    }
}

/// A job with the span that sent it. The loop runs the job in a child of
/// that span, so the trace of a hook goes on through the runtime (ADR
/// `opentelemetry`).
struct Sent {
    job: Job,
    from: tracing::Span,
    /// When the job came, for its wait (ADR `the-four-golden-signals`).
    at: std::time::Instant,
}

impl From<Job> for Sent {
    fn from(job: Job) -> Self {
        Self {
            job,
            from: tracing::Span::current(),
            at: std::time::Instant::now(),
        }
    }
}

/// Logs and counts a tick of the loop that failed.
fn tick_failed(error: &anyhow::Error) {
    tracing::warn!(error = %format!("{error:#}"), "a tick failed");
    crate::telemetry::metrics::loop_error("clock");
}

/// The earlier of two times. A missing time does not count.
fn earlier(one: Option<i64>, other: Option<i64>) -> Option<i64> {
    match (one, other) {
        (Some(one), Some(other)) => Some(one.min(other)),
        (one, other) => one.or(other),
    }
}

/// What a tick from outside did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticked {
    /// Whether the tick worked.
    pub worked: bool,
    /// The next wake and the waiting counts after the tick.
    pub status: HookStatus,
}

/// A tick from outside that waits in the job loop or runs there.
#[derive(Debug, Clone)]
struct OpenTick {
    /// When the first caller asked for it.
    since: tokio::time::Instant,
    /// What it did, once it ends.
    done: watch::Receiver<Option<Ticked>>,
}

impl OpenTick {
    /// Whether the tick still waits or runs. The loop drops the sender of
    /// a tick that it never ends, as when the daemon stops.
    fn is_open(&self) -> bool {
        self.done.has_changed().is_ok() && self.done.borrow().is_none()
    }

    /// Waits until the tick ends.
    async fn ended(mut self) -> Result<Ticked> {
        let ticked = *self
            .done
            .wait_for(Option::is_some)
            .await
            .context("the daemon dropped the tick")?;
        ticked.context("the daemon dropped the tick")
    }
}

/// What a caller that waits for a tick for a bounded time learns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// The tick ended.
    Done(Ticked),
    /// The job queue stayed full, so no tick waits or runs. The caller
    /// counts it as a failure: a hung loop with a full queue would
    /// otherwise look like work for ever.
    NotQueued,
    /// The tick still waits or runs.
    Working {
        /// How long ago the first caller asked for it.
        age: Duration,
        /// What waits for the owner now, with the next wake due now, so
        /// the caller asks again at once.
        status: HookStatus,
    },
}

/// What each hook answer says about a daemon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HookStatus {
    /// When the daemon needs a tick next, in epoch milliseconds: the first
    /// unfired timer or schedule slot (autumn-harvest #2650), or the next
    /// try of a kept answer. A host that sleeps needs a tick from outside
    /// then.
    pub next_wake_ms: Option<i64>,
    /// The kind of that wake, when the armed wake is due then: `heartbeat`,
    /// `brief`, `reflection` or `follow-up` (ADR
    /// `the-next-wake-names-its-kind`).
    pub next_wake_kind: Option<&'static str>,
    /// What waits for the owner (ADR 0057), when the daemon has stores.
    pub waiting: Option<littleguy_stores::waiting::Waiting>,
}

/// What waits for the owner in `stores`. A failed read logs and gives
/// none, so a hook still answers.
fn waiting_in(
    stores: &littleguy_stores::SqliteStores,
    kinds: littleguy_stores::waiting::CouncilKinds,
) -> Option<littleguy_stores::waiting::Waiting> {
    stores
        .waiting(kinds)
        .inspect_err(|error| tracing::warn!(%error, "the waiting counts could not be read"))
        .ok()
}

/// One button press, as each chat service gives it.
#[derive(Debug, Clone)]
struct Press {
    service: Service,
    user_id: String,
    custom_id: String,
    channel_id: String,
}

/// The chat channels that [`run`] starts.
#[derive(Debug, Clone, Default)]
pub struct Links {
    /// Discord, when it is on.
    #[cfg(feature = "discord")]
    pub discord: Option<DiscordLink>,
    /// Slack, when it is on.
    #[cfg(feature = "slack")]
    pub slack: Option<SlackLink>,
    /// The chat relay of zerg, which carries both services (ADR
    /// `chat-through-zerg`).
    #[cfg(feature = "chat-relay")]
    pub relay: Option<littleguy_channels::RelayApi>,
}

impl Links {
    /// These links with the chat relay `api`, which carries both
    /// services.
    #[cfg(feature = "chat-relay")]
    #[must_use]
    pub fn with_relay(mut self, api: littleguy_channels::RelayApi) -> Self {
        self.relay = Some(api);
        self
    }
}

/// How Slack reaches the daemon.
#[cfg(feature = "slack")]
#[derive(Debug, Clone)]
pub enum SlackLink {
    /// Socket Mode: the daemon holds a socket open. The client holds both
    /// tokens.
    Socket(littleguy_channels::SlackApi),
    /// The Events API: Slack calls the hooks, so a sleeping host wakes. The
    /// client holds the bot token, and the hooks check each request with
    /// the signing secret.
    Events {
        /// The Web API client, for the replies.
        api: littleguy_channels::SlackApi,
        /// The secret that signs each request from Slack.
        secret: littleguy_channels::SigningSecret,
    },
}

#[cfg(test)]
impl Links {
    /// Discord alone, on `link`.
    #[cfg(feature = "discord")]
    fn with_discord(link: DiscordLink) -> Self {
        Self {
            discord: Some(link),
            #[cfg(feature = "slack")]
            slack: None,
            #[cfg(feature = "chat-relay")]
            relay: None,
        }
    }

    /// Slack alone, on `link`.
    #[cfg(feature = "slack")]
    fn with_slack(link: SlackLink) -> Self {
        Self {
            #[cfg(feature = "discord")]
            discord: None,
            slack: Some(link),
            #[cfg(feature = "chat-relay")]
            relay: None,
        }
    }
}

/// The queue of the job loop, before [`run`] takes it.
#[derive(Debug)]
pub struct Jobs {
    tx: mpsc::Sender<Sent>,
    rx: mpsc::Receiver<Sent>,
}

/// A check that failed on a branch of the assistant, as zerg names it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailedCheck {
    /// The repository, as `owner/name`.
    pub repo: String,
    /// The branch, as `lg/<agent>/<topic>`.
    pub branch: String,
}

/// A new review of a PR of the assistant, as zerg names it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewReview {
    /// The repository, as `owner/name`.
    pub repo: String,
    /// The branch of the PR, as `lg/<agent>/<topic>`.
    pub branch: String,
    /// Whether the rounds of the review bots are used up. The assistant then
    /// files what is left as an issue and pushes no more fixes.
    #[serde(default)]
    pub last: bool,
}

/// What a fleet wake says about a branch of the assistant. The side thread
/// that pushed the branch takes the wake (ADR
/// `a-thread-with-its-own-sprite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchNews {
    /// A check failed on it.
    Failed(FailedCheck),
    /// Its PR has a new review (ADR `an-agent-answers-reviews`).
    Reviewed(NewReview),
}

/// A client of the job loop inside this process, such as the web pages.
///
/// Each request goes through [`Daemon::handle_request`] as the owner, so the
/// pages can do what `lg` can do, and no more.
#[derive(Debug, Clone)]
pub struct Handle {
    tx: mpsc::Sender<Sent>,
    uid: u32,
    /// The readers of live answers, when the daemon streams them.
    live: Option<Arc<live::Live>>,
    /// The reads that answer beside the loop, when the daemon has them.
    reads: Option<Arc<Reads>>,
    /// The newest tick that [`Self::hold_tick`] started.
    open_tick: Arc<tokio::sync::Mutex<Option<OpenTick>>>,
}

impl Handle {
    /// Sends `request` as the owner and waits for the answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon stops before it answers.
    pub async fn ask(&self, request: Request) -> Result<Response> {
        // A read answers at once, also while a run holds the loop.
        #[cfg(feature = "subthreads")]
        self.threads_ready(&request).await;
        if let Some(reads) = &self.reads
            && let Some(answer) = reads.answer(self.uid, &request).await
        {
            return Ok(answer);
        }
        self.ask_loop(request).await
    }

    /// Sends `request` as the owner, and returns its answer with the
    /// status that a hook answer carries. A read and its status answer
    /// beside the loop, so a run that holds the loop never delays them.
    /// zerg checks an upgrade with such a read.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon stops before it answers.
    pub async fn ask_with_status(&self, request: Request) -> Result<(Response, HookStatus)> {
        #[cfg(feature = "subthreads")]
        self.threads_ready(&request).await;
        if let Some(reads) = &self.reads
            && let Some(answer) = reads.answer(self.uid, &request).await
        {
            #[cfg(feature = "subthreads")]
            if subthreads::may_run(&request) {
                return Ok((answer, self.status_beside().await));
            }
            return Ok((answer, reads.status().unwrap_or_default()));
        }
        let answer = self.ask_loop(request).await?;
        // A write can book or end a timer, so its status comes from the loop.
        let status = self.status().await.unwrap_or_default();
        Ok((answer, status))
    }

    /// Sends `request` through the loop and waits for the answer.
    async fn ask_loop(&self, request: Request) -> Result<Response> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Sent::from(Job::Socket {
                uid: self.uid,
                request,
                reply,
            }))
            .await
            .context("the daemon is stopping")?;
        answer.await.context("the daemon dropped the request")
    }

    /// Answers each read from `reads`, beside the loop.
    #[must_use]
    pub fn with_reads(mut self, reads: Arc<Reads>) -> Self {
        self.reads = Some(reads);
        self
    }

    /// Why the memory is off although the config turns it on, for the alert
    /// of the pages (ADR `a-memory-that-does-not-open`).
    #[must_use]
    pub fn memory_down(&self) -> Option<String> {
        self.reads.as_ref()?.memory_down()
    }

    /// Streams chats with the readers of `live`.
    #[must_use]
    pub fn with_live(mut self, live: Arc<live::Live>) -> Self {
        self.live = Some(live);
        self
    }

    /// Sends `text` to the assistant as the owner, and returns its pieces:
    /// the text while the model writes it and what each tool call does, then
    /// the answer. Without live readers, the answer is the one piece. The chat runs to its end even
    /// when the receiver goes.
    #[must_use]
    pub fn chat_live(&self, text: String) -> mpsc::Receiver<live::Piece> {
        self.chat_live_as(crate::client::fresh_message_id(), text, true)
    }

    /// Sends `text` as [`Self::chat_live`] does, under the message id of
    /// the caller. A retry with the same id delivers once (the owner hook
    /// of a control plane, ADR 0058). Only with `tools` does the reader
    /// learn what each tool call does.
    #[must_use]
    pub fn chat_live_as(
        &self,
        message_id: String,
        text: String,
        tools: bool,
    ) -> mpsc::Receiver<live::Piece> {
        let (pieces, receiver) = mpsc::channel(live::LIVE_PIECES);
        if let Some(live) = &self.live {
            live.watch(&message_id, pieces.clone(), tools);
        }
        let handle = self.clone();
        crate::sprite_task::spawn(
            async move {
                let request = Request::Chat {
                    message_id: message_id.clone(),
                    text,
                };
                let answer = handle
                    .ask(request)
                    .await
                    .unwrap_or_else(|error| Response::Error {
                        message: format!("{error:#}"),
                    });
                if let Some(live) = &handle.live {
                    live.forget(&message_id);
                }
                let _ = pieces.send(live::Piece::Answer(answer)).await;
            }
            // The chat goes on in the trace of the hook that asked for it.
            .in_current_span(),
        );
        receiver
    }

    /// Sends an `editor_chat` or `editor_decide` as the owner, and returns
    /// its pieces as the socket streams them: the text, the tool calls and
    /// the editor calls, then the answer (ADR `the-assistant-in-an-editor`).
    /// Another request answers as its one piece. The op runs to its end
    /// even when the receiver goes.
    #[cfg(feature = "acp")]
    #[must_use]
    pub fn editor_live(&self, request: Request) -> mpsc::Receiver<live::Piece> {
        let (pieces, receiver) = mpsc::channel(live::LIVE_PIECES);
        let (request, watched) = match request {
            Request::EditorChat {
                message_id,
                text,
                editor,
            } => {
                let watched = (message_id.clone(), editor.clone());
                let request = Request::EditorChat {
                    message_id,
                    text,
                    editor,
                };
                (request, Some(watched))
            }
            // The editor of a decision goes to the reader only, as on the
            // socket.
            Request::EditorDecide {
                message_id,
                id,
                approve,
                reason,
                editor,
            } => {
                let watched = (message_id.clone(), editor);
                let request = Request::EditorDecide {
                    message_id,
                    id,
                    approve,
                    reason,
                    editor: None,
                };
                (request, Some(watched))
            }
            other => (other, None),
        };
        if let (Some(live), Some((message_id, editor))) = (&self.live, &watched) {
            live.watch_tools(message_id, pieces.clone(), editor.clone());
        }
        let handle = self.clone();
        crate::sprite_task::spawn(
            async move {
                let answer = handle
                    .ask(request)
                    .await
                    .unwrap_or_else(|error| Response::Error {
                        message: format!("{error:#}"),
                    });
                if let (Some(live), Some((message_id, _))) = (&handle.live, &watched) {
                    live.forget(message_id);
                }
                let _ = pieces.send(live::Piece::Answer(answer)).await;
            }
            .in_current_span(),
        );
        receiver
    }

    /// Gives `answer` to the editor call `call` at once, beside the loop:
    /// the loop waits for it.
    #[cfg(feature = "acp")]
    #[must_use]
    pub fn editor_answer(&self, call: &str, answer: crate::protocol::EditorAnswer) -> Response {
        let given = self
            .live
            .as_ref()
            .is_some_and(|live| live.answer(call, answer));
        crate::editor::answered(given, call)
    }

    /// Stops the op of the editor message `message_id` at once, beside the
    /// loop: the op holds the loop while it runs.
    #[cfg(feature = "acp")]
    #[must_use]
    pub fn editor_stop(&self, message_id: &str) -> Response {
        Response::Stopped {
            stopped: self.live.as_ref().is_some_and(|live| live.stop(message_id)),
        }
    }

    /// The status that the reads keep beside the loop. A hook that answers
    /// beside the loop, such as an editor answer, sends it.
    #[cfg(feature = "acp")]
    #[must_use]
    pub fn side_status(&self) -> HookStatus {
        self.reads
            .as_ref()
            .and_then(|reads| reads.status())
            .unwrap_or_default()
    }

    /// The next wake of the runtime and what waits for the owner.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon stops before it answers.
    pub async fn status(&self) -> Result<HookStatus> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Sent::from(Job::Status { reply }))
            .await
            .context("the daemon is stopping")?;
        answer.await.context("the daemon dropped the request")
    }

    /// Books the fleet wake `key` with its untrusted `note` as due now. A
    /// tick then runs it. The outer error says the daemon stops. The inner
    /// one says why the wake was not booked.
    ///
    /// `news` of a branch that a side thread pushed wakes that thread
    /// instead, beside the main chat (ADR `a-thread-with-its-own-sprite`).
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon stops before it answers.
    pub async fn fleet_wake(
        &self,
        key: String,
        note: String,
        news: Option<BranchNews>,
    ) -> Result<Result<(), String>> {
        #[cfg(all(feature = "subthreads", feature = "projects"))]
        if let Some(news) = &news
            && let Some(threads) = self.reads.as_ref().and_then(|reads| reads.threads())
        {
            match threads.wake_for_branch(&key, news).await {
                Ok(true) => return Ok(Ok(())),
                Ok(false) => {}
                Err(error) => return Ok(Err(format!("{error:#}"))),
            }
        }
        #[cfg(not(all(feature = "subthreads", feature = "projects")))]
        drop(news);
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Sent::from(Job::FleetWake { key, note, reply }))
            .await
            .context("the daemon is stopping")?;
        answer.await.context("the daemon dropped the wake")
    }

    /// Ticks the daemon now, as its own timer does, and waits until the
    /// runs block. Returns whether the tick worked, and the next wake.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon stops before it answers.
    #[cfg(any(test, feature = "subthreads"))]
    pub async fn tick(&self) -> Result<Ticked> {
        self.send_tick().await?.ended().await
    }

    /// Ticks the daemon as [`Self::tick`] does, and waits for `hold` at
    /// most. A tick of an earlier call that is still open is the tick of
    /// this call too. So a caller that asks again never queues a second
    /// tick behind the first (ADR `a-long-tick-answers-early`).
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon stops before the tick ends.
    pub async fn hold_tick(&self, hold: Duration) -> Result<Held> {
        let until = tokio::time::Instant::now() + hold;
        // A full job queue can hold the send too.
        let Ok(tick) = tokio::time::timeout_at(until, self.join_tick()).await else {
            return Ok(Held::NotQueued);
        };
        let tick = tick?;
        let since = tick.since;
        if let Ok(ticked) = tokio::time::timeout_at(until, tick.ended()).await {
            return ticked.map(Held::Done);
        }
        let status = self.reads.as_ref().and_then(|reads| reads.status());
        Ok(Held::Working {
            age: since.elapsed(),
            status: HookStatus {
                next_wake_ms: Some(jiff::Timestamp::now().as_millisecond()),
                next_wake_kind: None,
                waiting: status.and_then(|status| status.waiting),
            },
        })
    }

    /// The open tick of an earlier call, or a new one.
    async fn join_tick(&self) -> Result<OpenTick> {
        let mut open = self.open_tick.lock().await;
        if let Some(tick) = open.as_ref().filter(|tick| tick.is_open()) {
            return Ok(tick.clone());
        }
        let tick = self.send_tick().await?;
        *open = Some(tick.clone());
        drop(open);
        Ok(tick)
    }

    /// Sends a new tick to the loop.
    async fn send_tick(&self) -> Result<OpenTick> {
        let (reply, done) = watch::channel(None);
        let since = tokio::time::Instant::now();
        self.tx
            .send(Sent::from(Job::Tick { reply }))
            .await
            .context("the daemon is stopping")?;
        Ok(OpenTick { since, done })
    }
}

impl Jobs {
    /// The asker of the camel reply routes: it sends each message to this
    /// job loop.
    #[cfg(feature = "camel")]
    #[must_use]
    pub fn asker(&self) -> crate::camel::Asker {
        replies::asker(self.tx.downgrade())
    }
}

/// A job queue, and a handle on it that speaks as `owner_uid`.
#[must_use]
pub fn jobs(owner_uid: u32) -> (Handle, Jobs) {
    let (tx, rx) = mpsc::channel::<Sent>(64);
    (
        Handle {
            tx: tx.clone(),
            uid: owner_uid,
            live: None,
            reads: None,
            open_tick: Arc::default(),
        },
        Jobs { tx, rx },
    )
}

/// The request that waits in `stores`. A request that waited before a
/// restart still waits.
fn first_open(stores: Option<&SqliteStores>) -> Result<Option<i64>> {
    Ok(match stores {
        Some(stores) => stores.open_approvals()?.first().map(|record| record.id),
        None => None,
    })
}

/// Runs one chat message. A relayed message that comes while a request
/// waits is [`ChatFailure::Held`]: zerg keeps it, so nothing holds it in
/// memory, where a restart would lose it.
async fn chat_job(
    daemon: &mut Daemon,
    service: Service,
    message: &DmMessage,
    relayed: bool,
) -> Result<Option<Outgoing>, ChatFailure> {
    if relayed && daemon.waiting.is_some() {
        #[cfg(feature = "chat-relay")]
        {
            daemon.relay_held = true;
        }
        return Err(ChatFailure::Held);
    }
    daemon.chat(service, message).await.map_err(|error| {
        let error = format!("{error:#}");
        tracing::error!(%error, %service, "a chat message failed");
        ChatFailure::Failed(error)
    })
}

/// Runs one job on the runtime.
async fn run_job(daemon: &mut Daemon, job: Job) {
    // Each job may drive a run, so the marks are known first.
    if let Err(error) = daemon.know_marks().await {
        tracing::error!(error = %format!("{error:#}"), "the marks were not read");
    }
    match job {
        Job::Socket {
            uid,
            request,
            reply,
        } => {
            let response = daemon.handle_request(uid, request).await;
            // A client that hung up gets no answer. The op still ran.
            let _ = reply.send(response);
            daemon.release_held().await;
        }
        Job::Chat {
            service,
            message,
            relayed,
            reply,
        } => {
            let _ = reply.send(chat_job(daemon, service, &message, relayed).await);
        }
        Job::Delivered {
            sender,
            reply_to,
            message_id,
        } => {
            if let Err(error) = daemon.delivered(&sender, &reply_to, &message_id) {
                tracing::error!(error = %format!("{error:#}"), "the delivery cursor did not save");
            }
        }
        #[cfg(feature = "camel")]
        Job::Camel(apply) => daemon.camel(apply).await,
        #[cfg(feature = "camel")]
        Job::Ask(ask) => daemon.ask(ask).await,
        Job::Cursors { service, reply } => {
            let _ = reply.send(daemon.cursors(service));
        }
        Job::Press { press, reply } => {
            // The answer goes first: the chat waits three seconds for it.
            let (answer, decided) = daemon.take_press(&press);
            let _ = reply.send(answer);
            if let Some(record) = decided {
                daemon
                    .resume_after_press(&record, press.service, &press.channel_id)
                    .await;
            }
            daemon.release_held().await;
        }
        Job::Tick { reply } => {
            let _ = reply.send(Some(hook_tick(daemon).await));
        }
        Job::Status { reply } => {
            let _ = reply.send(daemon.hook_status());
        }
        Job::FleetWake { key, note, reply } => {
            let booked = daemon
                .book_fleet_wake(&key, &note)
                .map_err(|error| format!("{error:#}"));
            let _ = reply.send(booked);
        }
    }
}

impl Daemon {
    /// The [`queue`] of the loop of this daemon.
    #[cfg_attr(
        not(any(feature = "batch", feature = "thread-notices")),
        expect(
            clippy::unused_self,
            reason = "only the batch pace and the side threads come from the daemon"
        )
    )]
    fn queue(
        &self,
        rx: mpsc::Receiver<Sent>,
    ) -> (tokio::task::JoinHandle<()>, mpsc::Receiver<Queued>) {
        queue(
            rx,
            #[cfg(feature = "thread-notices")]
            self.reads(),
            #[cfg(feature = "batch")]
            Arc::clone(&self.kit.batching.pace),
        )
    }

    /// The answer to `press`, and the record to drive on after it.
    fn take_press(
        &mut self,
        press: &Press,
    ) -> (gate::PressAnswer, Option<littleguy_stores::ApprovalRecord>) {
        let Ok(user) = chat_sender(press.service, &press.user_id) else {
            return (gate::not_the_approver(), None);
        };
        self.press(&user, &press.custom_id)
    }
}

/// One tick from a hook, and the next wake after it.
async fn hook_tick(daemon: &mut Daemon) -> Ticked {
    let worked = match daemon.tick().await {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "a hook tick failed");
            false
        }
    };
    Ticked {
        worked,
        status: daemon.hook_status(),
    }
}

/// Runs the daemon until `stop` completes or the accept loop ends.
///
/// The loop holds the daemon and the camel context, so its future lives on
/// the heap.
///
/// # Errors
///
/// Returns an error only when the loop cannot start.
pub fn run(
    daemon: Daemon,
    listener: local::Listener,
    links: Links,
    camel: Option<Camel>,
    jobs: Jobs,
    stop: impl Future<Output = ()>,
) -> Pin<Box<impl Future<Output = Result<()>>>> {
    Box::pin(serve(daemon, listener, links, camel, jobs, stop))
}

/// Starts the chat services of `links`: the native bots, and the relay.
#[cfg_attr(
    not(any(feature = "discord", feature = "slack", feature = "chat-relay")),
    expect(
        clippy::missing_const_for_fn,
        reason = "a build without a chat service starts nothing here"
    )
)]
fn start_chats(
    daemon: &Daemon,
    links: Links,
    tx: &mpsc::Sender<Sent>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    #[cfg(feature = "discord")]
    if let Some(link) = links.discord {
        discord::start(daemon, link, tx, tasks);
    }
    #[cfg(feature = "slack")]
    if let Some(link) = links.slack {
        slack::start(daemon, link, tx, tasks);
    }
    #[cfg(feature = "chat-relay")]
    if let Some(api) = links.relay {
        relay::start(daemon, api);
    }
    // A build with no chat service starts no task here.
    #[cfg(not(any(feature = "discord", feature = "slack", feature = "chat-relay")))]
    let _ = (daemon, links);
    #[cfg(not(any(feature = "discord", feature = "slack")))]
    let _ = (tx, tasks);
}

/// Starts the upkeep beside the loop: the memory upkeep, and the build
/// sweep (ADR `old-builds-leave-the-disk`).
#[cfg(any(feature = "aletheia", feature = "disk"))]
fn start_upkeep(daemon: &mut Daemon, tasks: &mut Vec<tokio::task::JoinHandle<()>>) {
    #[cfg(feature = "aletheia")]
    start_memory_upkeep(daemon, tasks);
    #[cfg(feature = "disk")]
    daemon.start_disk(tasks);
}

/// A build with neither the memory store nor the sweep keeps no upkeep.
#[cfg(not(any(feature = "aletheia", feature = "disk")))]
const fn start_upkeep(_daemon: &mut Daemon, _tasks: &mut Vec<tokio::task::JoinHandle<()>>) {}

/// Starts the upkeep of the memory beside the loop, when the memory lives
/// in AletheiaDB: the hourly samples of its health (ADR `memory-health`)
/// and the fill of the vectors that wait (ADR
/// `embeddings-fill-in-the-background`). A SQLite store that does not
/// open only logs: the daemon serves without the samples.
#[cfg(feature = "aletheia")]
fn start_memory_upkeep(daemon: &mut Daemon, tasks: &mut Vec<tokio::task::JoinHandle<()>>) {
    let Some(memory) = daemon.kit.aletheia.clone() else {
        return;
    };
    // The vectors that wait fill beside the loop, so no read or write of
    // the memory waits for the embedder.
    tasks.push(tokio::spawn(crate::memory::fill_forever(Arc::clone(
        &memory,
    ))));
    // The facts that an import or an older build wrote get their entities
    // beside the loop, once per start (ADR `memory-is-an-entity-graph`).
    #[cfg(feature = "entity-graph")]
    tasks.push(crate::sprite_task::spawn(crate::memory::link_entities(
        Arc::clone(&memory),
    )));
    match daemon.kit.stores() {
        Ok(stores) => tasks.push(tokio::spawn(crate::memory_health::sample_forever(
            memory, stores,
        ))),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "the memory health keeps no samples");
        }
    }
}

/// One job on its way to the loop. The job of a person holds the pace
/// of the agent raised until the job ends (ADR
/// `unhurried-turns-go-by-batch`).
struct Queued {
    sent: Sent,
    #[cfg(feature = "batch")]
    _held: Option<littleguy_models::batch::Held>,
}

/// Whether a person waits for `job`: a request of the socket or the pages,
/// a chat message, a message of a camel reply route, or a press of a
/// button. A wake, a tick and a read of the cursors wait for no one.
const fn job_of_person(job: &Job) -> bool {
    match job {
        Job::Socket { .. } | Job::Chat { .. } | Job::Press { .. } => true,
        #[cfg(feature = "camel")]
        Job::Ask(_) => true,
        _ => false,
    }
}

/// The queue between the senders of jobs and the loop. It raises `pace` as
/// soon as the job of a person comes, while the loop may still run a tick.
/// It ends when every sender is gone, or the loop stops.
///
/// A press on the request of a side thread goes to that thread, so a long
/// turn of the main chat never holds it up (ADR
/// `a-side-thread-asks-in-the-chat`).
fn queue(
    mut from: mpsc::Receiver<Sent>,
    #[cfg(feature = "thread-notices")] reads: Arc<Reads>,
    #[cfg(feature = "batch")] pace: Arc<littleguy_models::Pace>,
) -> (tokio::task::JoinHandle<()>, mpsc::Receiver<Queued>) {
    let (tx, rx) = mpsc::channel::<Queued>(64);
    let task = tokio::spawn(async move {
        while let Some(sent) = from.recv().await {
            #[cfg(feature = "thread-notices")]
            let Some(sent) = subthreads::press_beside(&reads, sent) else {
                continue;
            };
            #[cfg(feature = "batch")]
            let held = job_of_person(&sent.job).then(|| pace.hold());
            #[cfg(not(feature = "batch"))]
            let _ = job_of_person(&sent.job);
            let queued = Queued {
                sent,
                #[cfg(feature = "batch")]
                _held: held,
            };
            if tx.send(queued).await.is_err() {
                break;
            }
        }
    });
    (task, rx)
}

/// How long the loop waits for its aborted tasks. A task in a blocking
/// call, such as a model call of an eval, stops only when the call ends.
/// The loop does not wait that long.
const TASKS_STOP: Duration = Duration::from_secs(5);

/// Aborts each task beside the loop, and waits for it for at most
/// [`TASKS_STOP`]. An aborted task stops only at its next await. So the
/// loop waits, and no task holds a store when the loop ends. A late write
/// then puts no file back in a folder that a fresh session removed.
async fn stop_tasks(tasks: Vec<tokio::task::JoinHandle<()>>) {
    for task in &tasks {
        task.abort();
    }
    let joined = async {
        for task in tasks {
            if let Err(error) = task.await
                && error.is_panic()
            {
                tracing::warn!(%error, "a task beside the loop panicked");
            }
        }
    };
    if tokio::time::timeout(TASKS_STOP, joined).await.is_err() {
        tracing::warn!("a task beside the loop did not stop in time");
    }
}

/// Starts the workers that check a skill, a prompt and the tests of a
/// project.
#[cfg(any(feature = "skills", feature = "prompt-optimizer", feature = "mutants"))]
fn start_checks(daemon: &mut Daemon, tasks: &mut Vec<tokio::task::JoinHandle<()>>) {
    #[cfg(feature = "skills")]
    tasks.extend(daemon.start_skill_evals());
    #[cfg(feature = "prompt-optimizer")]
    tasks.extend(daemon.start_prompt_evals());
    #[cfg(feature = "mutants")]
    tasks.extend(daemon.start_mutants());
}

/// The loop of [`run`].
async fn serve(
    mut daemon: Daemon,
    listener: local::Listener,
    links: Links,
    mut camel: Option<Camel>,
    jobs: Jobs,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let Jobs { tx, rx } = jobs;
    daemon.publish();
    // The side threads answer from the first connection on.
    #[cfg(feature = "subthreads")]
    let threads = daemon.start_threads();
    // Each job passes a queue that marks the jobs of a person, so a tick
    // that waits for a batch goes live (ADR `unhurried-turns-go-by-batch`).
    // It starts after the side threads, so it finds the asker of each press.
    let (queue, mut rx) = daemon.queue(rx);
    let mut tasks = vec![
        queue,
        tokio::spawn(accept_loop(
            listener,
            tx.clone(),
            daemon.live(),
            daemon.reads(),
        )),
    ];
    #[cfg(feature = "subthreads")]
    tasks.push(tokio::spawn(Arc::clone(&threads).wake_forever()));
    start_chats(&daemon, links, &tx, &mut tasks);
    start_upkeep(&mut daemon, &mut tasks);
    #[cfg(any(feature = "skills", feature = "prompt-optimizer", feature = "mutants"))]
    start_checks(&mut daemon, &mut tasks);
    #[cfg(feature = "camel")]
    if let Some(camel) = &camel {
        let pump = crate::camel::pump(camel.inbound(), tx.clone(), |apply| {
            Sent::from(Job::Camel(apply))
        });
        tasks.push(tokio::spawn(pump));
    }
    // A reload can start camel later. A weak sender lets the loop end when
    // every other sender is gone.
    let weak = tx.downgrade();
    drop(tx);
    if let Some(file) = daemon.config_file() {
        let watch = reload::watch(
            file.to_path_buf(),
            daemon.kit.watch_every,
            weak.clone(),
            daemon.owner_uid,
        );
        tasks.push(tokio::spawn(watch));
    }
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(stop);
    // A failure runs no job, and takes the same way out as a stop.
    let begun = daemon.listens();
    while begun.is_ok() {
        tokio::select! {
            queued = rx.recv() => {
                let Some(queued) = queued else { break };
                // A held pace stays raised while the job of a person runs.
                let Queued { sent: Sent { job, from, at }, .. } = queued;
                // The job runs in a child of the span that sent it, so a
                // hook and its runs are one trace (ADR `opentelemetry`).
                let kind = job.kind();
                let span = crate::telemetry::job_span(&from, kind);
                let started = std::time::Instant::now();
                // A job that waits on a model holds the Sprite running until
                // its runs block (M5.5). A pause would cut the run.
                match job {
                    Job::Socket { uid, request: Request::Reload, reply } => {
                        // Boxed, so the loop future stays small.
                        let answer = crate::sprite_task::while_busy(Box::pin(reload::reload_job(
                            &mut daemon,
                            &mut camel,
                            &mut tasks,
                            &weak,
                            uid,
                        )))
                        .instrument(span.clone())
                        .await;
                        let _ = reply.send(answer);
                    }
                    job => {
                        crate::sprite_task::while_busy(Box::pin(run_job(&mut daemon, job)))
                            .instrument(span.clone())
                            .await;
                    }
                }
                crate::telemetry::end_job(&span, kind, at, started);
            }
            _ = ticker.tick() => {
                // A tick with nothing due ends at once and holds nothing.
                // A tick that runs an op holds the Sprite until it ends.
                if let Err(error) = crate::sprite_task::while_busy(Box::pin(daemon.tick())).await {
                    tick_failed(&error);
                }
            }
            () = &mut stop => break,
        }
        // Each job may change what a read sees: a pair, a reload, a skill.
        daemon.publish();
    }
    // A turn of a side thread ends before its files close.
    #[cfg(feature = "subthreads")]
    threads.close().await;
    stop_tasks(tasks).await;
    // No job runs now. A reply route that waits fails at once.
    drop(rx);
    #[cfg(feature = "camel")]
    if let Some(camel) = camel {
        camel.stop().await;
    }
    #[cfg(not(feature = "camel"))]
    let _ = camel;
    #[cfg(feature = "oauth")]
    if let Some(connections) = daemon.connections.take() {
        connections.stop().await;
    }
    begun
}

/// Asks the daemon for the cursors of `service`.
#[cfg_attr(
    not(any(feature = "discord", feature = "slack")),
    expect(
        dead_code,
        reason = "a build without a chat service has no chat to feed it"
    )
)]
async fn cursors(jobs: &mpsc::Sender<Sent>, service: Service) -> Option<Vec<Cursor>> {
    let (reply, cursors) = oneshot::channel();
    jobs.send(Sent::from(Job::Cursors { service, reply }))
        .await
        .ok()?;
    Some(cursors.await.unwrap_or_default())
}

/// Runs one message and sends its reply. A failed send moves no cursor, so
/// the history read after the next reconnect tries it again.
#[cfg_attr(
    not(any(feature = "discord", feature = "slack")),
    expect(
        dead_code,
        reason = "only a native bot feeds it; the relay calls try_deliver"
    )
)]
async fn deliver(chats: &Chats, jobs: &mpsc::Sender<Sent>, service: Service, message: DmMessage) {
    // A native chat logs a failure and reads the history again later.
    let _ = try_deliver(chats, jobs, service, message, false).await;
}

/// Why a chat message got no reply.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatFailure {
    /// A request waits for a decision. The sender keeps the message and
    /// brings it again after the decision.
    #[error("a request waits for a decision, so the message waits too")]
    Held,
    /// The run or the send failed.
    #[error("{0}")]
    Failed(String),
}

/// Runs one message and sends its reply, and says why when either step
/// failed. The relay hook answers that error, so zerg tries the message
/// again. The message id keys the op, so the retry runs nothing new and
/// sends the last answer, or the parts of it that did not go out.
#[cfg_attr(
    not(any(feature = "discord", feature = "slack", feature = "chat-relay")),
    expect(
        dead_code,
        reason = "a build without a chat service has no chat to feed it"
    )
)]
async fn try_deliver(
    chats: &Chats,
    jobs: &mpsc::Sender<Sent>,
    service: Service,
    message: DmMessage,
    relayed: bool,
) -> Result<(), ChatFailure> {
    let stopped = || ChatFailure::Failed(String::from("the daemon stopped"));
    let (reply, answer) = oneshot::channel();
    let job = Job::Chat {
        service,
        message,
        relayed,
        reply,
    };
    jobs.send(Sent::from(job)).await.map_err(|_| stopped())?;
    let Some(outgoing) = answer.await.map_err(|_| stopped())?? else {
        return Ok(());
    };
    if let Err(error) = chats
        .send_once(
            &outgoing.key(service),
            service,
            &outgoing.channel_id,
            &outgoing.text,
        )
        .await
    {
        tracing::warn!(%error, %service, "a chat reply did not go out");
        return Err(ChatFailure::Failed(format!(
            "the reply did not go out: {error}"
        )));
    }
    if let Some(sender) = outgoing.track {
        let _ = jobs
            .send(Sent::from(Job::Delivered {
                sender,
                reply_to: outgoing.channel_id,
                message_id: outgoing.message_id,
            }))
            .await;
    }
    Ok(())
}

/// Hands one press to the daemon, and returns its answer.
#[cfg_attr(
    not(any(feature = "discord", feature = "slack", feature = "chat-relay")),
    expect(
        dead_code,
        reason = "a build without a chat service has no chat to feed it"
    )
)]
async fn decide_press(jobs: &mpsc::Sender<Sent>, press: Press) -> Option<gate::PressAnswer> {
    let (reply, answer) = oneshot::channel();
    jobs.send(Sent::from(Job::Press { press, reply }))
        .await
        .ok()?;
    answer.await.ok()
}

async fn accept_loop(
    listener: local::Listener,
    tx: mpsc::Sender<Sent>,
    live: Arc<live::Live>,
    reads: Arc<Reads>,
) {
    loop {
        match local::accept(&listener).await {
            Ok(stream) => {
                let tx = tx.clone();
                let live = Arc::clone(&live);
                let reads = Arc::clone(&reads);
                tokio::spawn(async move {
                    if let Err(error) = serve_connection(stream, tx, &live, &reads).await {
                        tracing::debug!(error = %format!("{error:#}"), "a connection failed");
                    }
                });
            }
            Err(error) => {
                tracing::warn!(%error, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Writes one JSON line.
async fn write_line(
    write: &mut local::WriteHalf,
    line: &(impl serde::Serialize + Sync),
) -> Result<()> {
    let mut out = serde_json::to_vec(line)?;
    out.push(b'\n');
    write.write_all(&out).await.context("writing a line")
}

/// Hands a `chat_stream` to the owner as a chat, and writes each piece of
/// its answer as a line while the model writes it. Returns the answer.
///
/// The reader of the message id goes in before the op reaches the owner,
/// so no piece of the op comes too early.
/// Answers one request of the socket: a read at once, any other request
/// through the loop.
async fn answer_socket(
    uid: u32,
    request: Request,
    tx: &mpsc::Sender<Sent>,
    reads: &Reads,
) -> Result<Response> {
    // A read answers at once, also while a run holds the loop.
    if let Some(answer) = reads.answer(uid, &request).await {
        return Ok(answer);
    }
    let (reply, answer) = oneshot::channel();
    tx.send(Sent::from(Job::Socket {
        uid,
        request,
        reply,
    }))
    .await
    .context("the daemon is stopping")?;
    answer.await.context("the daemon dropped the request")
}

/// What a stream of a chat shows of its message.
#[derive(Debug, Clone)]
enum Watch<'a> {
    /// The text of the message with this id, and what each of its tool
    /// calls does when the flag is set.
    Text(&'a str, bool),
    /// The text and the whole tool calls of the message with this id (ADR
    /// `the-assistant-in-an-editor`).
    #[cfg(feature = "acp")]
    Tools(&'a str, Option<crate::protocol::EditorFolder>),
}

async fn stream_chat(
    uid: u32,
    request: Request,
    watch: Watch<'_>,
    tx: &mpsc::Sender<Sent>,
    taps: &live::Live,
    write: &mut local::WriteHalf,
) -> Result<Response> {
    let (pieces, taken) = mpsc::channel(live::LIVE_PIECES);
    let message_id = match watch {
        Watch::Text(message_id, tools) => {
            taps.watch(message_id, pieces, tools);
            message_id
        }
        #[cfg(feature = "acp")]
        Watch::Tools(message_id, editor) => {
            taps.watch_tools(message_id, pieces, editor);
            message_id
        }
    };
    let (reply, answer) = oneshot::channel();
    let job = Job::Socket {
        uid,
        request,
        reply,
    };
    let result = if tx.send(Sent::from(job)).await.is_ok() {
        relay(answer, taken, write).await
    } else {
        Err(anyhow::anyhow!("the daemon is stopping"))
    };
    taps.forget(message_id);
    result
}

/// How often a relay checks that its client is still connected.
const HANG_UP_CHECK: Duration = Duration::from_secs(1);

/// Writes each piece as it comes, until the answer comes.
///
/// The sink sends each piece during the drive, before the owner answers,
/// so the pieces that still wait then are written first. When the reader
/// goes, the op runs to its end. The relay then closes the pieces of the
/// op. So each editor call of the op ends at once, and does not wait for
/// its limit (issue 317).
async fn relay(
    answer: oneshot::Receiver<Response>,
    mut taken: mpsc::Receiver<live::Piece>,
    write: &mut local::WriteHalf,
) -> Result<Response> {
    let mut answer = std::pin::pin!(answer);
    let mut written = Ok(());
    let mut gone = false;
    let response = loop {
        tokio::select! {
            biased;
            Some(piece) = taken.recv() => {
                if let (Ok(()), Some(line)) = (&written, wire_piece(piece)) {
                    written = write_line(write, &line).await;
                }
                if written.is_err() && !gone {
                    gone = true;
                    taken.close();
                }
            }
            () = hung_up(write), if !gone => {
                gone = true;
                taken.close();
            }
            response = &mut answer => break response,
        }
    };
    while let Ok(piece) = taken.try_recv() {
        if let (Ok(()), Some(line)) = (&written, wire_piece(piece)) {
            written = write_line(write, &line).await;
        }
    }
    written.and_then(|()| response.context("the daemon dropped the request"))
}

/// Ends when the peer of `write` closes the whole stream.
///
/// The bridge closes its write side after it sends its request. So an end
/// of file on the read side is not a hang-up.
async fn hung_up(write: &local::WriteHalf) {
    while local::open(write).await {
        tokio::time::sleep(HANG_UP_CHECK).await;
    }
}

/// A live piece as a line of the wire. The answer is the response line,
/// not a piece, and the sink never sends it.
pub fn wire_piece(piece: live::Piece) -> Option<crate::protocol::Piece> {
    match piece {
        live::Piece::Restart => Some(crate::protocol::Piece::Restart),
        live::Piece::Text(text) => Some(crate::protocol::Piece::Delta { text }),
        live::Piece::Tool(piece) => Some(crate::protocol::Piece::Tool(piece)),
        #[cfg(feature = "acp")]
        live::Piece::EditorCall(call) => Some(crate::protocol::Piece::EditorCall(call)),
        live::Piece::Answer(_) => None,
    }
}

/// Why the socket refuses a caller with the uid of the daemon.
pub const SANDBOXED_PEER: &str = "this socket takes no request from code in a sandbox";

/// Whether the process `pid` is in the user namespace of this daemon.
///
/// The process sandbox runs each call in a new user namespace with the uid
/// of the daemon. So a peer with that uid in another namespace is code
/// that the assistant runs, and it must not act as the owner (ADR 0032).
/// A peer that cannot be checked counts as one in another namespace.
#[cfg(target_os = "linux")]
#[must_use]
pub fn in_our_user_namespace(pid: Option<i32>) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    let ours = std::fs::read_link("/proc/self/ns/user");
    let theirs = std::fs::read_link(format!("/proc/{pid}/ns/user"));
    matches!((ours, theirs), (Ok(ours), Ok(theirs)) if ours == theirs)
}

/// Whether the process `pid` is in the user namespace of this daemon. This
/// system has no user namespaces, and no process sandbox, so it is.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub const fn in_our_user_namespace(_pid: Option<i32>) -> bool {
    true
}

/// `answer` when `uid` is the owner, for a request that answers beside the
/// loop. Anyone else gets an error.
#[cfg(feature = "acp")]
fn owner_only(uid: u32, reads: &Reads, answer: impl FnOnce() -> Response) -> Response {
    if reads.owner_uid() == Some(uid) {
        answer()
    } else {
        Response::Error {
            message: String::from("only the owner of the daemon may do that"),
        }
    }
}

/// The answer to one parsed request of the socket. A chat writes its
/// pieces to `write` first.
async fn respond(
    uid: u32,
    request: Request,
    tx: &mpsc::Sender<Sent>,
    taps: &live::Live,
    reads: &Reads,
    write: &mut local::WriteHalf,
) -> Result<Response> {
    // A chat of a side thread streams from the loop of that thread (ADR
    // `a-littleguy-has-side-threads`).
    #[cfg(feature = "subthreads")]
    let request = match request {
        Request::InSubthread { thread, request } if subthreads::streams(&request) => {
            if reads.owner_uid() != Some(uid) {
                return Ok(Response::Error {
                    message: String::from("only the owner of the daemon may do that"),
                });
            }
            let handle = match reads.enter_thread(thread).await {
                Ok(handle) => handle,
                Err(error) => {
                    return Ok(Response::Error {
                        message: format!("{error:#}"),
                    });
                }
            };
            let Some(live) = handle.live.clone() else {
                return Ok(Response::Error {
                    message: String::from("this side thread streams no chat"),
                });
            };
            return Box::pin(respond(uid, *request, &handle.tx, &live, reads, write)).await;
        }
        request => request,
    };
    Ok(match request {
        Request::ChatStream {
            message_id,
            text,
            tools,
        } => {
            let request = Request::Chat {
                message_id: message_id.clone(),
                text,
            };
            let watch = Watch::Text(&message_id, tools);
            stream_chat(uid, request, watch, tx, taps, write).await?
        }
        #[cfg(feature = "acp")]
        Request::EditorChat {
            message_id,
            text,
            editor,
        } => {
            let request = Request::EditorChat {
                message_id: message_id.clone(),
                text,
                editor: editor.clone(),
            };
            let watch = Watch::Tools(&message_id, editor);
            stream_chat(uid, request, watch, tx, taps, write).await?
        }
        #[cfg(feature = "acp")]
        Request::EditorDecide {
            message_id,
            id,
            approve,
            reason,
            editor,
        } => {
            let request = Request::EditorDecide {
                message_id: message_id.clone(),
                id,
                approve,
                reason,
                editor: None,
            };
            let watch = Watch::Tools(&message_id, editor);
            stream_chat(uid, request, watch, tx, taps, write).await?
        }
        // The loop waits for this answer, so it never queues there.
        #[cfg(feature = "acp")]
        Request::EditorAnswer { call, answer } => owner_only(uid, reads, || {
            crate::editor::answered(taps.answer(&call, answer), &call)
        }),
        // The op holds the loop, so a stop never queues there.
        #[cfg(feature = "acp")]
        Request::EditorStop { message_id } => owner_only(uid, reads, || Response::Stopped {
            stopped: taps.stop(&message_id),
        }),
        // A command answers at once when its request is a read.
        #[cfg(feature = "acp")]
        Request::EditorCommand { line } => {
            match crate::editor::parse(&line, jiff::Timestamp::now().as_millisecond()) {
                Ok(request) => {
                    crate::editor::answer(&answer_socket(uid, request, tx, reads).await?)
                }
                Err(text) => Response::Reply { text, usage: None },
            }
        }
        request => answer_socket(uid, request, tx, reads).await?,
    })
}

async fn serve_connection(
    stream: local::Stream,
    tx: mpsc::Sender<Sent>,
    taps: &live::Live,
    reads: &Reads,
) -> Result<()> {
    let peer = local::caller(&stream).context("reading the peer credentials")?;
    let uid = peer.uid;
    let (read, mut write) = stream.into_split();
    // A caller with another uid is no owner, and the uid rules hold for it.
    // A caller with our uid must also be in our user namespace.
    if uid == crate::system::uid() && !in_our_user_namespace(peer.pid) {
        tracing::warn!(pid = ?peer.pid, "refused a socket caller from a sandbox");
        let refused = Response::Error {
            message: String::from(SANDBOXED_PEER),
        };
        return write_line(&mut write, &refused).await;
    }
    // Only the owner sends an editor answer, which can hold a whole file
    // (issue #305). So only the owner gets the larger read limit.
    let owner = sends_answers(reads, uid);
    let limit = request_size::read_limit(owner);
    let mut reader = BufReader::new(read.take(u64::try_from(limit).unwrap_or(u64::MAX) + 1));
    // The line is bytes, not text. The cap can cut a character in two, and
    // a caller can send bytes that are not UTF-8. Each one gets an answer.
    let mut line = Vec::new();
    reader
        .read_until(b'\n', &mut line)
        .await
        .context("reading the request")?;
    // A line above the read limit is cut, so it is not parsed.
    let parsed = (line.len() <= limit).then(|| serde_json::from_slice::<Request>(&line));
    let answer = matches!(parsed, Some(Ok(ref request)) if is_editor_answer(request));
    let response = match parsed {
        Some(parsed) if request_size::admits(line.len(), owner, answer) => match parsed {
            Ok(request) => respond(uid, request, &tx, taps, reads, &mut write).await?,
            Err(error) => Response::Error {
                message: format!("the request is not valid: {error}"),
            },
        },
        // The text gives the limit that the line broke.
        None => Response::Error {
            message: too_long_for(limit),
        },
        Some(_) => Response::Error {
            message: too_long(),
        },
    };
    write_line(&mut write, &response).await
}

/// Whether `uid` may send an `editor_answer`: the owner. Before the first
/// view, no caller may.
#[cfg(feature = "acp")]
fn sends_answers(reads: &Reads, uid: u32) -> bool {
    reads.owner_uid() == Some(uid)
}

/// A build without `acp` takes no `editor_answer`.
#[cfg(not(feature = "acp"))]
const fn sends_answers(_reads: &Reads, _uid: u32) -> bool {
    false
}

/// Whether `request` is an `editor_answer`, which may pass the small
/// limit of a request line.
const fn is_editor_answer(request: &Request) -> bool {
    #[cfg(feature = "acp")]
    {
        match request {
            Request::EditorAnswer { .. } => true,
            Request::InSubthread { request, .. } => {
                matches!(**request, Request::EditorAnswer { .. })
            }
            _ => false,
        }
    }
    #[cfg(not(feature = "acp"))]
    {
        let _ = request;
        false
    }
}

#[cfg(all(test, target_os = "linux"))]
mod namespace_tests {
    #[test]
    fn this_process_is_in_its_own_namespace_and_no_pid_is_not() {
        assert!(super::in_our_user_namespace(Some(
            std::process::id().cast_signed()
        )));
        assert!(!super::in_our_user_namespace(None));
        assert!(
            !super::in_our_user_namespace(Some(i32::MAX)),
            "a process that cannot be read counts as a stranger"
        );
    }
}

#[cfg(feature = "ahead")]
mod ahead;
#[cfg(feature = "brief-wait")]
mod brief_wait;
mod busy;
mod conflicts;
#[cfg(feature = "gate")]
mod context_gate;
mod conversation;
#[cfg(feature = "council")]
mod council;
#[cfg(feature = "diary")]
mod diary;
#[cfg(feature = "discord")]
mod discord;
mod disk;
mod gate;
mod held;
#[cfg(feature = "history")]
mod history;
#[cfg(feature = "lately")]
mod lately;
pub mod live;
mod lost_files;
mod merge;
pub mod one_shot;
#[cfg(feature = "skills")]
mod task_skills;
pub use reads::Reads;
#[cfg(feature = "coach")]
mod coach;
#[cfg(feature = "skills")]
mod lessons;
mod mutants;
mod patches;
#[cfg(feature = "plans")]
mod plans;
#[cfg(feature = "prompt-optimizer")]
mod prompts;
mod reads;
#[cfg(feature = "refine")]
mod refine;
#[cfg(feature = "reflexes")]
mod reflexes;
mod reload;
#[cfg(feature = "camel")]
mod replies;
#[cfg(feature = "reversibility")]
mod reversibility;
#[cfg(feature = "auto-approve")]
mod review;
#[cfg(feature = "rhythm")]
mod rhythm;
mod runs;
mod scripts;
#[cfg(feature = "session-cases")]
mod session_cases;
#[cfg(feature = "shelf")]
mod shelf;
#[cfg(feature = "skill-improve")]
mod skill_improve;
#[cfg(feature = "skills")]
mod skills;
#[cfg(feature = "sources")]
mod sources;
mod usage;
mod whose;
#[cfg(feature = "discord")]
pub use discord::DiscordLink;
#[cfg(feature = "chat-relay")]
mod relay;
#[cfg(feature = "acp-load")]
mod replay;
#[cfg(feature = "chat-relay")]
pub use relay::{RelayAnswer, RelayInbox};
#[cfg(feature = "slack")]
mod slack;
#[cfg(feature = "subthreads")]
pub mod subthreads;
#[cfg(feature = "slack")]
pub use slack::SlackInbox;

/// The answer to a request of the side threads in a daemon that hosts
/// none: a build without them, `lg run`, or a side thread itself.
fn no_threads(request: &Request) -> Response {
    let message = if cfg!(feature = "subthreads") {
        String::from("this assistant has no side threads here: only lg serve runs them")
    } else {
        crate::features::missing("a side thread", "subthreads")
    };
    if matches!(request, Request::Subthreads) {
        Response::Off { message }
    } else {
        Response::Error { message }
    }
}

/// The turns of the main chat, oldest first, for the tool of a side
/// thread that reads them.
///
/// # Errors
///
/// Returns an error when the runtime database cannot be read.
#[cfg(feature = "subthreads")]
pub fn main_turns(main: &crate::subthreads::lookup::MainChat) -> Result<Vec<Turn>> {
    use littleguy_stores::runtime_reads::RuntimeFile as _;
    match reads::committed_state(&main.state, main.runtime.path(), &main.assistant)? {
        reads::Committed::State(state) => Ok(state.spine().turns.clone()),
        reads::Committed::NoRun => Ok(Vec::new()),
        reads::Committed::Unknown => bail!("the main chat cannot be read now. Try again later"),
    }
}

/// The turns of the side thread at `state`.
#[cfg(feature = "subthreads")]
fn turns_at(state: Option<&autumn_harvest_agent::AgentState>) -> Vec<Turn> {
    state.map_or_else(Vec::new, |state| turns(&state.transcript))
}

/// The spine of the conversation at `state`.
fn spine_at(state: Option<&autumn_harvest_agent::AgentState>) -> crate::unread::kept::Spine {
    state.map_or_else(Default::default, |state| spine(&state.transcript))
}

/// The unread answer for the thread `spine`, against the seen mark and the
/// `kept` news in `stores`. The caller reads `kept` before the state of
/// `spine`. Then the thread is at least as new as the anchor of each row.
///
/// # Errors
///
/// Returns an error when the stores cannot read the mark.
fn unread_of(
    spine: &crate::unread::kept::Spine,
    stores: &SqliteStores,
    kept: &[crate::protocol::KeptNews],
) -> Result<Response> {
    let mark = stores.seen_mark()?;
    Ok(Response::Unread {
        count: crate::unread::kept::count(spine, mark.as_ref(), kept),
    })
}

/// The chat thread of `spine`: its turns, the rows of `kept` that left the
/// window, and the newest row. The caller reads `kept` before the state of
/// `spine`.
fn thread_of(spine: &crate::unread::kept::Spine, kept: &[crate::protocol::KeptNews]) -> Response {
    let earlier = crate::unread::kept::left(spine, kept)
        .into_iter()
        .cloned()
        .collect();
    Response::Thread {
        turns: spine.turns.clone(),
        earlier,
        kept: kept.iter().map(|row| row.id).max().unwrap_or(0),
    }
}

/// Keeps `mark` as the point that the owner saw last. The kept news that
/// the page showed goes: each row up to `shown`, and each row that `mark`
/// covers in the thread `spine`.
///
/// # Errors
///
/// Returns an error when the stores cannot write.
fn mark_seen(
    spine: &crate::unread::kept::Spine,
    stores: &SqliteStores,
    mark: &crate::protocol::SeenMark,
    shown: u64,
) -> Result<Response> {
    stores.settle_news(Some(mark), |_, kept| {
        crate::unread::kept::seen(spine, mark, kept, shown)
    })?;
    Ok(Response::Seen)
}

/// Keeps each unread news turn of `transcript` that no row holds yet, so
/// the news outlives the window (ADR `news-outlives-the-window`). A
/// failure only warns: the news still counts while it stays in the window.
///
/// The spine keys the settle. An op settles before and after its drive,
/// and with no tick between, the second settle of one op and the first of
/// the next see the same spine. Then the store skips the read of the rows
/// (`docs/sql-profiles/kept-news-settle-once`).
fn keep_news(kit: &reload::Kit, transcript: &[autumn_harvest_agent::ChatMessage]) {
    keep_news_of(kit, Arc::new(spine(transcript)));
}

/// Keeps the unread news of the thread `spine`, as [`keep_news`] does.
fn keep_news_of(kit: &reload::Kit, spine: Arc<crate::unread::kept::Spine>) {
    // A side thread has no ticks, so it has no news of its own.
    let Some(stores) = kit.stores.as_ref().filter(|_| !kit.is_seated()) else {
        return;
    };
    if let Err(error) = stores.settle_news_keyed(spine, |spine, mark, kept| {
        crate::unread::kept::keep(spine, mark, kept)
    }) {
        tracing::warn!(%error, "the news did not keep");
    }
}

/// The text turns of `transcript`, oldest first. A turn joins the text
/// parts of one message. Tool calls, tool results, system text and the note
/// of an undo are not turns, and a message with no text is left out.
fn turns(transcript: &[autumn_harvest_agent::ChatMessage]) -> Vec<Turn> {
    spine(transcript).turns
}

/// The text turns of `transcript`, and the print of each text message,
/// tick prompts too. The kept news finds its turns with it (ADR
/// `news-outlives-the-window`).
fn spine(transcript: &[autumn_harvest_agent::ChatMessage]) -> crate::unread::kept::Spine {
    use autumn_harvest_agent::ChatRole;
    let mut spine = crate::unread::kept::Spine::default();
    // A tick prompt is not a person. Each answer after it, up to the next
    // person, is the assistant on its own. A tick can write text beside a
    // tool call before its news.
    let mut after_tick = false;
    for message in transcript {
        // The engine writes the note of an undo for the model. It ends no
        // tick (issue #657).
        if crate::engine_note::is_note(message) {
            continue;
        }
        let text = message_text(message);
        if text.is_empty() {
            continue;
        }
        let from = match message.role {
            ChatRole::User if crate::wake::is_tick(&text) => {
                after_tick = true;
                spine.tick(&text);
                continue;
            }
            ChatRole::User => {
                after_tick = false;
                Speaker::Person
            }
            ChatRole::Assistant if after_tick => Speaker::Unprompted,
            ChatRole::Assistant => Speaker::Assistant,
            ChatRole::System | ChatRole::Tool => continue,
        };
        spine.turn(Turn { from, text });
    }
    spine
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(feature = "discord")]
    use littleguy_channels::DiscordRest;
    #[cfg(feature = "slack")]
    use littleguy_channels::SlackApi;
    use littleguy_core::OwnerName;
    use littleguy_models::OfflineModel;

    use super::*;

    /// A tick that kept a no-change verdict says so in its row, as a
    /// success (ADR `no-change-is-a-pass`).
    #[cfg(feature = "self-debug")]
    #[test]
    fn a_tick_row_names_its_no_change_verdict() {
        let trace = crate::trace::TickTrace {
            run_id: String::from("r:s1"),
            tools: vec![
                String::from("read_issues"),
                String::from("no_change_needed"),
            ],
            refused: Vec::new(),
            answer: String::from("HEARTBEAT_OK"),
        };
        let concluded = "concluded: no change needed (already_fixed) for issue 12 in app";
        assert_eq!(
            tick_outcome(None, 0, Some(&trace), Some(concluded)),
            "ran; called read_issues, no_change_needed; nothing to tell (HEARTBEAT_OK); \
             concluded: no change needed (already_fixed) for issue 12 in app"
        );
        assert_eq!(
            tick_outcome(None, 1, Some(&trace), None),
            "ran; called read_issues, no_change_needed; nothing to tell (HEARTBEAT_OK); \
             ended 1 booked wake"
        );
    }
    /// The row of a tick names each call that the harness refused, and only
    /// the calls of the newest tick (issue #535).
    #[cfg(feature = "self-debug")]
    #[test]
    fn a_tick_row_names_its_refused_calls() {
        use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};
        let said = |role, content| ChatMessage { role, content };
        let text = |text: &str| ContentPart::Text(String::from(text));
        let call = |id: &str, name: &str| ContentPart::ToolCall {
            id: String::from(id),
            name: String::from(name),
            arguments: serde_json::json!({}),
        };
        let result = |id: &str, content: &str| ContentPart::ToolResult {
            tool_call_id: String::from(id),
            content: String::from(content),
        };
        let beat = format!("{}\nlook around", crate::wake::HEARTBEAT_MARK);
        let denied = r#"{"error":"denied by policy: this run may only read data"}"#;
        let transcript = vec![
            said(ChatRole::User, vec![text(&beat)]),
            said(ChatRole::Assistant, vec![call("c0", "older")]),
            said(ChatRole::Tool, vec![result("c0", denied)]),
            said(ChatRole::User, vec![text(&beat)]),
            said(
                ChatRole::Assistant,
                vec![call("c1", "write_file"), call("c2", "now")],
            ),
            said(
                ChatRole::Tool,
                vec![result("c1", denied), result("c2", r#""12:00""#)],
            ),
            // A provider that gives the same id again names a new call.
            said(
                ChatRole::Assistant,
                vec![call("c1", "mail_send"), call("c3", "fetch")],
            ),
            said(
                ChatRole::Tool,
                vec![
                    result("c1", r#"{"error":"denied: no approval arrived within 9s"}"#),
                    result("c3", r#"{"error":"the page was not found"}"#),
                ],
            ),
            said(ChatRole::Assistant, vec![text("Done.")]),
            said(ChatRole::User, vec![text("hi")]),
            said(ChatRole::Assistant, vec![call("c4", "run_code")]),
            said(ChatRole::Tool, vec![result("c4", denied)]),
        ];
        let refused = refused_in_tick(&transcript);
        assert_eq!(refused, ["write_file", "mail_send"]);
        assert!(refused_in_tick(&transcript[9..]).is_empty(), "no tick");
        // The note of an undo does not end the tick (issue #657).
        let mut undone = transcript;
        undone.insert(6, crate::engine_note::tests::note());
        assert_eq!(refused_in_tick(&undone), ["write_file", "mail_send"]);
        let mut trace = crate::trace::TickTrace {
            run_id: String::from("r:s1"),
            tools: vec![String::from("now"), String::from("fetch")],
            refused,
            answer: String::from("Done."),
        };
        assert_eq!(
            ran_with(&trace),
            "ran; called now, fetch; was refused write_file, mail_send; answered: Done."
        );
        trace.tools.clear();
        assert_eq!(
            ran_with(&trace),
            "ran; was refused write_file, mail_send; answered: Done."
        );
        trace.refused.clear();
        assert_eq!(ran_with(&trace), "ran; no tool calls; answered: Done.");
    }
    use crate::protocol::MAX_REQUEST_BYTES;

    const UID: u32 = 1000;

    fn config() -> Config {
        Config::for_owner(OwnerName::new("mark").unwrap())
    }

    fn request(id: &str, text: &str) -> Request {
        Request::Chat {
            message_id: String::from(id),
            text: String::from(text),
        }
    }

    fn open(db: &Path, model: Arc<OfflineModel>) -> Daemon {
        Daemon::open(db, &config(), model, UID, false).unwrap()
    }

    /// zerg keeps a relayed message while a request waits, and lg tells
    /// it once when the wait ends.
    #[cfg(feature = "chat-relay")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_relayed_message_waits_in_zerg_while_a_request_waits() {
        use littleguy_channels::RelayApi;
        use littleguy_channels::testing::relay::{FakeRelay, RELAY_TOKEN};

        let fake = FakeRelay::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut config = config();
        config.slack.allowed = vec![SenderId::new("slack:U1").unwrap()];
        // A relayed daemon runs both chat services, as `lg serve` does.
        let extras = Extras {
            slack: true,
            ..Extras::default()
        };
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &config,
            Arc::new(OfflineModel::new()),
            UID,
            true,
            extras,
        )
        .unwrap();
        relay::start(&daemon, RelayApi::new(fake.url.clone(), RELAY_TOKEN));
        let message = DmMessage {
            id: String::from("1700.2"),
            channel_id: String::from("C7"),
            author_id: String::from("U1"),
            content: String::from("hi"),
        };
        let chat = |relayed: bool| {
            let (reply, answer) = oneshot::channel();
            let job = Job::Chat {
                service: Service::Slack,
                message: message.clone(),
                relayed,
                reply,
            };
            (job, answer)
        };
        daemon.waiting = Some(1);
        let (job, answer) = chat(true);
        run_job(&mut daemon, job).await;
        assert_eq!(answer.await.unwrap(), Err(ChatFailure::Held));
        assert!(daemon.held.is_empty(), "nothing waits in memory");
        // The wait goes on, so lg says nothing yet.
        daemon.release_held().await;
        assert_eq!(fake.released(), 0);

        daemon.waiting = None;
        daemon.release_held().await;
        tokio::time::timeout(Duration::from_secs(10), fake.wait_for_released(1))
            .await
            .unwrap();
        // One wait gets one release.
        daemon.release_held().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(fake.released(), 1);

        // zerg brings the message again, and it runs.
        let (job, answer) = chat(true);
        run_job(&mut daemon, job).await;
        let outgoing = answer.await.unwrap().unwrap().unwrap();
        assert_eq!(outgoing.text, "littleguy (offline): you said 'hi'");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_gets_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(OfflineModel::new());
        let mut daemon = open(&dir.path().join("lg.db"), Arc::clone(&model));
        let response = daemon.handle_request(UID, request("m-1", "hello")).await;
        assert_eq!(
            reply_text(&response),
            "littleguy (offline): you said 'hello'"
        );
        assert_eq!(model.calls(), 1);
        assert_eq!(daemon.assistant().as_str(), "assistant/mark");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_daemon_leaves_no_wal_after_an_op() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("m-1", "hello")).await;
        // The op read its state over the reader, so the reader holds a
        // connection now.
        let mut wal = db.clone().into_os_string();
        wal.push("-wal");
        assert!(Path::new(&wal).exists(), "the runtime writes a WAL");
        drop(daemon);
        assert!(!Path::new(&wal).exists(), "the runtime closes last");
    }

    /// The owner reads keep a connection too, and it closes before the
    /// runtime.
    #[cfg(all(feature = "history", feature = "self-debug"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_daemon_leaves_no_wal_after_the_reads_of_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("cli-1", "hello")).await;
        let view = daemon.view();
        for _ in 0..2 {
            let past = view.answer(&Request::Conversations).await;
            assert!(
                matches!(&past, Some(Ok(Response::Conversations { entries, .. })) if entries.len() == 1),
                "{past:?}"
            );
            let spend = view.answer(&Request::Spend { since_ms: 0 }).await;
            assert!(matches!(spend, Some(Ok(Response::Spend { .. }))));
        }
        let wal = dir.path().join("lg.db-wal");
        assert!(wal.exists(), "the runtime writes a WAL");
        // The view outlives the daemon, as a page in flight does.
        drop(daemon);
        assert!(!wal.exists(), "the runtime closes last");
        drop(view);
    }

    /// Checks that the state an op reads is the state of the runtime query.
    async fn same_state(daemon: &mut Daemon) {
        let id = daemon.assistant().clone();
        let read = daemon.op_state(&id).await.unwrap();
        let engine = sqlite::state(&daemon.rt, &id).await.unwrap();
        assert!(read.is_some(), "the run has a state");
        assert!(
            matches!(
                reads::committed_state(&daemon.state_reader, &daemon.kit.runtime, &id),
                Ok(reads::Committed::State(_))
            ),
            "the snapshot gives the state, so the op replays no run"
        );
        assert_eq!(
            serde_json::to_value(read.as_deref().map(Conversation::state)).unwrap(),
            serde_json::to_value(&engine).unwrap(),
            "the op reads the state that the query gives"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_op_reads_the_state_that_the_runtime_gives() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        let id = daemon.assistant().clone();
        assert!(
            daemon.op_state(&id).await.unwrap().is_none(),
            "no run, no state"
        );
        for n in 0..3 {
            daemon
                .handle_request(UID, request(&format!("m-{n}"), &format!("hello {n}")))
                .await;
            same_state(&mut daemon).await;
        }
        // A tick drives the run between two ops.
        daemon.tick().await.unwrap();
        same_state(&mut daemon).await;
        // A clear ends the conversation, and the next op starts a new one.
        daemon.handle_request(UID, Request::NewConversation).await;
        same_state(&mut daemon).await;
        daemon
            .handle_request(UID, request("m-9", "hello again"))
            .await;
        same_state(&mut daemon).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_reads_between_two_ops_share_one_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        let id = daemon.assistant().clone();
        let mut last: Option<Arc<Conversation>> = None;
        for n in 0..3 {
            daemon
                .handle_request(UID, request(&format!("m-{n}"), &format!("hello {n}")))
                .await;
            let kept = daemon.op_state(&id).await.unwrap().unwrap();
            daemon.publish();
            for read in [Request::Thread, Request::Unread, Request::History] {
                let beside = daemon.reads().answer(UID, &read).await;
                let looped = daemon.handle_request(UID, read).await;
                assert_eq!(beside, Some(looped), "a kept thread answers as a new one");
            }
            assert_eq!(kept.spine().turns, turns(&kept.transcript));
            let again = daemon.op_state(&id).await.unwrap().unwrap();
            assert!(Arc::ptr_eq(&kept, &again), "no op ran, so no read decodes");
            assert!(
                last.is_none_or(|last| !Arc::ptr_eq(&last, &kept)),
                "an op makes a new conversation"
            );
            last = Some(kept);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_state_on_file_is_the_state_that_the_runtime_gives() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        let reader = littleguy_stores::runtime_state::StateReader::default();
        let before = reads::committed_state(&reader, &db, daemon.assistant()).unwrap();
        assert!(
            matches!(before, reads::Committed::NoRun),
            "no run, no state"
        );
        for n in 0..3 {
            daemon
                .handle_request(UID, request(&format!("m-{n}"), &format!("hello {n}")))
                .await;
        }
        let engine = daemon.state().await.unwrap().unwrap();
        let reads::Committed::State(file) =
            reads::committed_state(&reader, &db, daemon.assistant()).unwrap()
        else {
            panic!("the run has a snapshot");
        };
        assert_eq!(file.transcript, engine.transcript);
        assert_eq!(file.workspace, engine.workspace);
        assert_eq!(file.segments, engine.segments);
        assert_eq!(file.last_answer, engine.last_answer);
        // The reads answer the history as the loop does.
        daemon.publish();
        let beside = daemon.reads().answer(UID, &Request::History).await;
        let looped = daemon.handle_request(UID, Request::History).await;
        assert_eq!(beside, Some(looped));
        // A stranger gets nothing beside the loop. The loop refuses it.
        assert_eq!(
            daemon.reads().answer(UID + 1, &Request::History).await,
            None
        );
        // A write is never a read.
        assert_eq!(
            daemon.reads().answer(UID, &request("m-9", "hi")).await,
            None
        );
    }

    #[test]
    fn the_moved_marker_sits_beside_the_database() {
        assert_eq!(
            moved_marker(Path::new("/d/lg.db")),
            Path::new("/d/lg.db.moved")
        );
    }

    #[cfg(feature = "history")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_runtime_apart_from_the_home_holds_the_runs() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home").join("lg.db");
        let runtime = dir.path().join("fleet").join("mark.harvest.db");
        let extras = Extras {
            runtime: Some(runtime.clone()),
            ..Extras::default()
        };
        let mut daemon = Daemon::open_with(
            &home,
            &config(),
            Arc::new(OfflineModel::new()),
            UID,
            false,
            extras,
        )
        .unwrap();
        daemon
            .handle_request(UID, request("cli-1-1", "hello"))
            .await;
        assert!(runtime.exists(), "the runs live in the runtime file");
        assert!(!home.exists(), "the home keeps no runtime");
        let Response::Conversations { entries, .. } =
            daemon.handle_request(UID, Request::Conversations).await
        else {
            panic!("a listing");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].first_text, "hello");
        // The runtime holds its lock, so a second daemon cannot open it.
        let second = Daemon::open_with(
            &dir.path().join("other").join("lg.db"),
            &config(),
            Arc::new(OfflineModel::new()),
            UID,
            false,
            Extras {
                runtime: Some(runtime.clone()),
                ..Extras::default()
            },
        );
        let error = format!("{:#}", second.unwrap_err());
        assert!(error.contains("harvest.db"), "{error}");
        drop(daemon);
        // A home whose runtime moved never starts an empty one.
        std::fs::write(moved_marker(&home), runtime.display().to_string()).unwrap();
        let error = Daemon::open(&home, &config(), Arc::new(OfflineModel::new()), UID, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("moved to"), "{error}");
        assert!(!home.exists());
    }

    #[cfg(feature = "history")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_conversation_leaves_the_old_one_to_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        let empty = daemon.handle_request(UID, Request::Conversations).await;
        assert!(
            matches!(&empty, Response::Conversations { entries, keep_days: 30, partial: false, owner: Some(owner) } if entries.is_empty() && *owner == config().owner.as_str()),
            "an empty history lists no conversation and names its owner"
        );
        daemon
            .handle_request(UID, request("cli-1-1", "hello"))
            .await;
        daemon.handle_request(UID, request("cli-2-1", "tea")).await;
        daemon.handle_request(UID, Request::NewConversation).await;
        daemon
            .handle_request(UID, request("cli-3-1", "again"))
            .await;

        let Response::Conversations { entries, .. } =
            daemon.handle_request(UID, Request::Conversations).await
        else {
            panic!("a listing");
        };
        let shape: Vec<(i64, &str, bool)> = entries
            .iter()
            .map(|entry| (entry.turns, entry.first_text.as_str(), entry.live))
            .collect();
        assert_eq!(shape, [(1, "again", true), (2, "hello", false)]);

        let old = entries[1].id;
        let Response::Conversation { turns, .. } = daemon
            .handle_request(UID, Request::Conversation { id: old })
            .await
        else {
            panic!("a conversation");
        };
        let said: Vec<(Speaker, &str)> = turns
            .iter()
            .map(|turn| (turn.from, turn.text.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (Speaker::Person, "hello"),
                (Speaker::Assistant, "littleguy (offline): you said 'hello'"),
                (Speaker::Person, "tea"),
                (Speaker::Assistant, "littleguy (offline): you said 'tea'"),
            ]
        );
        // The reads answer the same beside the loop.
        daemon.publish();
        let beside = daemon
            .reads()
            .answer(UID, &Request::Conversation { id: old })
            .await;
        assert_eq!(beside, Some(Response::Conversation { id: old, turns }));
        // Only the owner reads it.
        let stranger = daemon.handle_request(UID + 1, Request::Conversations).await;
        assert!(
            matches!(stranger, Response::Error { .. }),
            "a stranger cannot read the history"
        );
    }

    #[cfg(feature = "history-find")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_find_folds_the_letters_of_each_script_through_the_sift() {
        // Issue #287. SQLite `lower` folds only ASCII, so the sift must not
        // drop these rows.
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon
            .handle_request(UID, request("cli-1-1", "ÉCOLE de musique"))
            .await;
        daemon
            .handle_request(UID, request("cli-2-1", "un cafe\u{301} au \u{212A}iosk"))
            .await;
        daemon
            .handle_request(UID, request("cli-3-1", "日本語"))
            .await;
        let cases: [(&str, &[&str]); 5] = [
            ("école", &["ÉCOLE"]),
            ("caf\u{e9}", &["caf\u{e9}"]),
            ("cafe", &[]),
            ("kiosk", &["Kiosk"]),
            ("日本", &["日本"]),
        ];
        for (words, want) in cases {
            let Response::FoundPast { hits, .. } = daemon
                .handle_request(
                    UID,
                    Request::FindPast {
                        words: words.to_owned(),
                    },
                )
                .await
            else {
                panic!("a find");
            };
            let got: Vec<&str> = hits.iter().map(|hit| hit.snippet.hit.as_str()).collect();
            assert_eq!(got, want, "{words}");
        }
    }

    #[cfg(feature = "history-find")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_find_names_the_conversation_of_each_turn_that_holds_the_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon
            .handle_request(UID, request("cli-1-1", "book the Dentist\nfor Friday"))
            .await;
        daemon.handle_request(UID, request("cli-2-1", "tea")).await;
        daemon.handle_request(UID, Request::NewConversation).await;
        daemon
            .handle_request(UID, request("cli-3-1", "did THE dentist call?"))
            .await;
        let find = |words: &str| Request::FindPast {
            words: words.to_owned(),
        };
        let Response::FoundPast { phrase, hits, more } =
            daemon.handle_request(UID, find("  the   dentist ")).await
        else {
            panic!("a find");
        };
        assert_eq!(phrase, "the dentist");
        assert!(!more);
        let shape: Vec<(&str, &str, &str, bool)> = hits
            .iter()
            .map(|hit| {
                let snippet = &hit.snippet;
                (
                    snippet.before.as_str(),
                    snippet.hit.as_str(),
                    snippet.after.as_str(),
                    hit.live,
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("did ", "THE dentist", " call?", true),
                ("book ", "the Dentist", " for Friday", false),
            ],
            "the newest first, each run of white space as one space"
        );
        let Response::Conversations { entries, .. } =
            daemon.handle_request(UID, Request::Conversations).await
        else {
            panic!("a listing");
        };
        assert_eq!(
            hits[1].conversation, entries[1].id,
            "it links its conversation"
        );
        // The clock line before each turn is no text of the owner.
        let Response::FoundPast { hits, .. } = daemon
            .handle_request(UID, find(littleguy_core::clock::CLOCK_MARK))
            .await
        else {
            panic!("a find");
        };
        assert_eq!(hits, Vec::new());
        // An empty find says so, and the reads answer beside the loop.
        assert!(matches!(
            daemon.handle_request(UID, find(" \n ")).await,
            Response::Error { .. }
        ));
        assert!(matches!(
            daemon.handle_request(UID, find(&"x".repeat(201))).await,
            Response::Error { .. }
        ));
        daemon.publish();
        let beside = daemon.reads().answer(UID, &find("tea")).await;
        assert!(
            matches!(&beside, Some(Response::FoundPast { hits, .. }) if hits.len() == 1),
            "{beside:?}"
        );
        let stranger = daemon.handle_request(UID + 1, find("tea")).await;
        assert!(
            matches!(stranger, Response::Error { .. }),
            "a stranger cannot find in the history"
        );
    }

    #[cfg(feature = "aletheia")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_memory_that_does_not_open_leaves_the_daemon_serving() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config();
        cfg.memory.enabled = true;
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &cfg,
            Arc::new(OfflineModel::new()) as Arc<dyn AgentModel>,
            UID,
            false,
            Extras {
                memory_down: Some(String::from("a temporal rule was violated")),
                ..Extras::default()
            },
        )
        .unwrap();
        let reply = daemon
            .handle_request(
                UID,
                Request::Chat {
                    message_id: String::from("m1"),
                    text: String::from("hello"),
                },
            )
            .await;
        assert!(
            matches!(reply, Response::Reply { .. }),
            "the chat has a reply"
        );
        let Response::Error { message } = daemon.handle_request(UID, Request::MemoryHealth).await
        else {
            panic!("the health says why the memory is off");
        };
        assert!(message.contains("a temporal rule was violated"));
        let recall = Request::Recall {
            query: "tea".into(),
            what: None,
            limit: None,
            as_of: None,
        };
        let Response::Error { message } = daemon.handle_request(UID, recall).await else {
            panic!("a recall says why the memory is off");
        };
        assert!(message.contains("a temporal rule was violated"));
        // Each change of the memory says the cause, not "off".
        let keep = Request::MemoryKeep {
            id: 1,
            digest: String::from("d"),
        };
        let end = Request::MemoryEnd {
            block: String::from("memory"),
            text: String::from("tea"),
        };
        let merge = Request::MemoryMerge {
            a: String::from("tea"),
            b: String::from("chai"),
        };
        for (name, change) in [
            ("keep", keep),
            ("drop", Request::MemoryDrop { id: 1 }),
            ("restore", Request::MemoryRestore { id: 1 }),
            ("end", end),
            ("merge", merge),
        ] {
            let Response::Error { message } = daemon.handle_request(UID, change).await else {
                panic!("{name} says why the memory is off");
            };
            assert!(message.contains("a temporal rule was violated"), "{name}");
            assert!(!message.contains("[memory]"), "{name}");
        }
        // No write went to memory.db in place of the store.
        let fallback = crate::memory::path_for(&dir.path().join("lg.db"));
        if fallback.exists() {
            let episodes = littleguy_stores::SqliteStores::open(&fallback)
                .unwrap()
                .memory_rows()
                .unwrap()
                .logs;
            assert_eq!(episodes.iter().map(|(_, log)| log.len()).sum::<usize>(), 0);
        }
    }

    #[cfg(feature = "aletheia")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_chat_keeps_an_episode_that_the_memory_health_counts() {
        let dir = tempfile::tempdir().unwrap();
        let stores = Arc::new(
            littleguy_stores::aletheia::AletheiaStores::open_in_memory(
                Arc::new(littleguy_core::embed::HashingEmbedder::default()),
                0,
            )
            .await
            .unwrap(),
        );
        let mut cfg = config();
        cfg.memory.enabled = true;
        let model = Arc::new(OfflineModel::new());
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &cfg,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
            Extras {
                aletheia: Some(Arc::clone(&stores)),
                ..Extras::default()
            },
        )
        .unwrap();
        let before = stores.health().await.unwrap();
        let reply = daemon
            .handle_request(
                UID,
                Request::Chat {
                    message_id: String::from("m1"),
                    text: String::from("hello"),
                },
            )
            .await;
        assert!(
            matches!(reply, Response::Reply { .. }),
            "the chat has a reply"
        );
        let Response::MemoryHealth { health } =
            daemon.handle_request(UID, Request::MemoryHealth).await
        else {
            panic!("a health");
        };
        let episodes = health
            .labels
            .iter()
            .find(|label| label.label == "Episode")
            .map_or(0, |label| label.nodes);
        assert_eq!(episodes, 1, "a chat keeps one episode");
        assert!(health.nodes > before.nodes);
        // The reads answer the same beside the loop.
        daemon.publish();
        assert!(matches!(
            daemon.reads().answer(UID, &Request::MemoryHealth).await,
            Some(Response::MemoryHealth { .. })
        ));
        let stranger = daemon.handle_request(UID + 1, Request::MemoryHealth).await;
        assert!(
            matches!(stranger, Response::Error { .. }),
            "a stranger reads no memory"
        );
    }

    #[cfg(feature = "aletheia")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_recalls_the_memory_without_a_model_call() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let stores = Arc::new(
            littleguy_stores::aletheia::AletheiaStores::open_in_memory(
                Arc::new(littleguy_core::embed::HashingEmbedder::default()),
                littleguy_core::config::DEFAULT_HISTORY,
            )
            .await
            .unwrap(),
        );
        stores
            .apply(
                &crate::recall::scope_of("mark"),
                MemoryOp::Add {
                    block: "memory".into(),
                    text: "Kestrel owes Marta five coins".into(),
                },
                &EditKey::new("k1"),
            )
            .await
            .unwrap();
        let mut cfg = config();
        cfg.memory.enabled = true;
        let model = Arc::new(OfflineModel::new());
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &cfg,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
            Extras {
                aletheia: Some(stores),
                ..Extras::default()
            },
        )
        .unwrap();
        let ask = Request::Recall {
            query: "Kestrel coins".into(),
            what: Some("facts".into()),
            limit: None,
            as_of: None,
        };
        let Response::Recalled { hits, .. } = daemon.handle_request(UID, ask.clone()).await else {
            panic!("a recall");
        };
        assert_eq!(hits[0].text, "Kestrel owes Marta five coins");
        assert_eq!(model.calls(), 0, "a recall calls no model");
        // The reads answer the same beside the loop.
        daemon.publish();
        assert_eq!(
            daemon.reads().answer(UID, &ask).await,
            Some(Response::Recalled {
                hits,
                dropped: None
            })
        );
        let stranger = daemon.handle_request(UID + 1, ask).await;
        assert!(
            matches!(stranger, Response::Error { .. }),
            "a stranger cannot read the memory"
        );
    }

    /// ADR `memory-is-an-entity-graph`: only the owner merges two names of
    /// one thing, and an unmerge undoes it.
    #[cfg(feature = "entity-graph")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_merges_and_unmerges_two_names() {
        use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
        let dir = tempfile::tempdir().unwrap();
        let stores = Arc::new(
            littleguy_stores::aletheia::AletheiaStores::open_in_memory(
                Arc::new(littleguy_core::embed::HashingEmbedder::default()),
                littleguy_core::config::DEFAULT_HISTORY,
            )
            .await
            .unwrap(),
        );
        for (n, text) in ["Mark | owns | zerg", "the owner | drinks | green tea"]
            .into_iter()
            .enumerate()
        {
            stores
                .apply(
                    &crate::recall::scope_of("mark"),
                    MemoryOp::Add {
                        block: "memory".into(),
                        text: text.into(),
                    },
                    &EditKey::new(format!("k{n}")),
                )
                .await
                .unwrap();
        }
        let mut cfg = config();
        cfg.memory.enabled = true;
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &cfg,
            Arc::new(OfflineModel::new()) as Arc<dyn AgentModel>,
            UID,
            false,
            Extras {
                aletheia: Some(stores),
                ..Extras::default()
            },
        )
        .unwrap();
        let merge = Request::MemoryMerge {
            a: "Mark".into(),
            b: "the owner".into(),
        };
        let stranger = daemon.handle_request(UID + 1, merge.clone()).await;
        assert!(
            matches!(stranger, Response::Error { .. }),
            "a stranger cannot merge"
        );
        let Response::MemoryMerged { text } = daemon.handle_request(UID, merge.clone()).await
        else {
            panic!("a merge");
        };
        assert_eq!(text, "\"Mark\" and \"the owner\" are one entity now");
        let again = daemon.handle_request(UID, merge).await;
        let Response::Error { message } = again else {
            panic!("a second merge is refused");
        };
        assert!(message.contains("one entity already"));
        let unmerge = Request::MemoryUnmerge {
            name: "the owner".into(),
        };
        let Response::MemoryMerged { text } = daemon.handle_request(UID, unmerge).await else {
            panic!("an unmerge");
        };
        assert_eq!(text, "\"the owner\": 1 merge ended");
        let unknown = daemon
            .handle_request(
                UID,
                Request::MemoryUnmerge {
                    name: "nobody".into(),
                },
            )
            .await;
        assert!(
            matches!(unknown, Response::Error { .. }),
            "an unknown name is refused"
        );
    }

    /// ADR `memory-is-an-entity-graph`: a build without the entity graph
    /// refuses a merge and an unmerge, and names the missing feature.
    #[cfg(not(feature = "entity-graph"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_build_without_the_entity_graph_refuses_a_merge() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(OfflineModel::new()) as Arc<dyn AgentModel>,
            UID,
            false,
            Extras::default(),
        )
        .unwrap();
        let missing = crate::features::missing("a merge of entities", "entity-graph");
        for request in [
            Request::MemoryMerge {
                a: "Mark".into(),
                b: "the owner".into(),
            },
            Request::MemoryUnmerge {
                name: "Mark".into(),
            },
        ] {
            let Response::Error { message } = daemon.handle_request(UID, request).await else {
                panic!("a refusal");
            };
            assert_eq!(message, missing);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_recall_with_memory_off_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        let ask = Request::Recall {
            query: "tea".into(),
            what: None,
            limit: None,
            as_of: None,
        };
        assert!(matches!(
            daemon.handle_request(UID, ask).await,
            Response::Off { .. }
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_same_message_id_runs_once() {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(OfflineModel::new());
        let mut daemon = open(&dir.path().join("lg.db"), Arc::clone(&model));
        daemon.handle_request(UID, request("m-1", "hello")).await;
        let again = daemon.handle_request(UID, request("m-1", "hello")).await;
        assert_eq!(
            again,
            Response::Duplicate {
                last_answer: Some(String::from("littleguy (offline): you said 'hello'"))
            }
        );
        assert_eq!(model.calls(), 1);
        assert_eq!(daemon.state().await.unwrap().unwrap().segments, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn another_user_is_dropped_and_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(OfflineModel::new());
        let mut daemon = open(&dir.path().join("lg.db"), Arc::clone(&model));
        let response = daemon.handle_request(UID + 1, request("m-1", "hi")).await;
        assert_eq!(response, Response::Dropped);
        assert_eq!(model.calls(), 0);
        assert!(daemon.state().await.unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_history_shows_the_text_turns_to_the_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        assert_eq!(
            daemon.handle_request(UID, Request::History).await,
            Response::History { turns: Vec::new() }
        );
        daemon.handle_request(UID, request("m-1", "hello")).await;
        assert_eq!(
            daemon.handle_request(UID, Request::History).await,
            Response::History {
                turns: vec![
                    Turn {
                        from: Speaker::Person,
                        text: String::from("hello"),
                    },
                    Turn {
                        from: Speaker::Assistant,
                        text: String::from("littleguy (offline): you said 'hello'"),
                    },
                ]
            }
        );
        let stranger = daemon.handle_request(UID + 1, Request::History).await;
        // The assertion prints no response, so a failure logs no turn.
        assert!(matches!(
            stranger,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[test]
    fn a_turn_keeps_text_and_leaves_out_tools() {
        use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};
        let call = ContentPart::ToolCall {
            id: String::from("c1"),
            name: String::from("list_files"),
            arguments: serde_json::json!({}),
        };
        let transcript = vec![
            ChatMessage::text(ChatRole::User, "what is there?"),
            ChatMessage {
                role: ChatRole::Assistant,
                content: vec![call],
            },
            ChatMessage::text(ChatRole::Tool, "notes/a.md"),
            ChatMessage {
                role: ChatRole::Assistant,
                content: vec![
                    ContentPart::Text(String::from("One file.")),
                    ContentPart::Text(String::from(" ")),
                ],
            },
        ];
        assert_eq!(
            turns(&transcript),
            vec![
                Turn {
                    from: Speaker::Person,
                    text: String::from("what is there?"),
                },
                Turn {
                    from: Speaker::Assistant,
                    text: String::from("One file."),
                },
            ]
        );
    }

    #[test]
    fn a_tick_answer_speaks_on_its_own_and_its_prompt_is_hidden() {
        use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};
        let tick = format!("{}\nCheck your goals.", crate::wake::HEARTBEAT_MARK);
        let call = ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: String::from("c1"),
                name: String::from("list_plans"),
                arguments: serde_json::json!({}),
            }],
        };
        // A tick can write text beside a tool call before its news.
        let mut preamble = call.clone();
        preamble
            .content
            .insert(0, ContentPart::Text(String::from("Checking goals.")));
        let transcript = vec![
            ChatMessage::text(ChatRole::User, "hi"),
            ChatMessage::text(ChatRole::Assistant, "hello"),
            ChatMessage::text(ChatRole::User, tick.clone()),
            call,
            ChatMessage::text(ChatRole::Tool, "{}"),
            ChatMessage::text(ChatRole::Assistant, "Goal 1 shipped."),
            ChatMessage::text(ChatRole::User, "nice"),
            ChatMessage::text(ChatRole::Assistant, "thanks"),
            ChatMessage::text(ChatRole::User, tick),
            preamble,
            ChatMessage::text(ChatRole::Tool, "{}"),
            ChatMessage::text(ChatRole::Assistant, "Goal 2 is due."),
        ];
        let from: Vec<Speaker> = turns(&transcript).iter().map(|turn| turn.from).collect();
        assert_eq!(
            from,
            [
                Speaker::Person,
                Speaker::Assistant,
                Speaker::Unprompted,
                Speaker::Person,
                Speaker::Assistant,
                Speaker::Unprompted,
                Speaker::Unprompted
            ]
        );
    }

    /// The engine writes the note of an undo, not a person. So it is no
    /// turn, and the news of its tick stays news (issue #657).
    #[test]
    fn the_note_of_an_undo_is_no_turn_and_keeps_the_tick() {
        use autumn_harvest_agent::{ChatMessage, ChatRole};
        let tick = format!("{}\nCheck your goals.", crate::wake::HEARTBEAT_MARK);
        let note = crate::engine_note::tests::note;
        let transcript = vec![
            ChatMessage::text(ChatRole::User, "hi"),
            note(),
            ChatMessage::text(ChatRole::Assistant, "hello"),
            ChatMessage::text(ChatRole::User, tick),
            note(),
            ChatMessage::text(ChatRole::Assistant, "Goal 1 shipped."),
        ];
        let from: Vec<Speaker> = turns(&transcript).iter().map(|turn| turn.from).collect();
        assert_eq!(
            from,
            [Speaker::Person, Speaker::Assistant, Speaker::Unprompted]
        );
        assert_eq!(
            answer_in(&transcript, "hi"),
            Response::Reply {
                text: String::from("hello"),
                usage: None
            }
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_message_id_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        let response = daemon.handle_request(UID, request("", "hi")).await;
        assert!(matches!(response, Response::Error { .. }));
    }

    /// The message is acknowledged, then the process dies before it runs.
    /// A new daemon runs it once, and a finished turn is never paid again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_runs_an_acknowledged_message_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let id = AgentId::new("assistant", "mark").unwrap();
        {
            let first = Arc::new(OfflineModel::new());
            let mut daemon = open(&db, Arc::clone(&first));
            let op = AgentOp::message_with_id("hello", "m-1");
            sqlite::send(&mut daemon.rt, &id, &op, Some("m-1")).unwrap();
            assert_eq!(first.calls(), 0);
        }
        let second = Arc::new(OfflineModel::new());
        let mut daemon = open(&db, Arc::clone(&second));
        daemon.tick().await.unwrap();
        assert_eq!(second.calls(), 1);
        let state = daemon.state().await.unwrap().unwrap();
        assert_eq!(
            state.last_answer.as_deref(),
            Some("littleguy (offline): you said 'hello'")
        );
        drop(daemon);

        let third = Arc::new(OfflineModel::new());
        let mut daemon = open(&db, Arc::clone(&third));
        daemon.tick().await.unwrap();
        assert_eq!(
            third.calls(),
            0,
            "a recorded turn is replayed, not paid again"
        );
    }

    /// Sends `line` as it is, and reads one line. A Unix socket tells the
    /// daemon the end of a line with no newline. A pipe of Windows cannot,
    /// so there such a line gets one.
    async fn raw(socket: &Path, line: &[u8]) -> Response {
        let mut line = line.to_vec();
        if cfg!(windows) && !line.ends_with(b"\n") {
            line.push(b'\n');
        }
        let stream = local::connect(socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(&line).await.unwrap();
        write.shutdown().await.unwrap();
        let mut answer = String::new();
        BufReader::new(read).read_line(&mut answer).await.unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    /// Sends `line`, and reads every line of the answer.
    async fn lines(socket: &Path, line: &serde_json::Value) -> Vec<serde_json::Value> {
        let stream = local::connect(socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        let mut lines = Vec::new();
        let mut reader = BufReader::new(read);
        let mut text = String::new();
        while reader.read_line(&mut text).await.unwrap() > 0 {
            lines.push(serde_json::from_str(&text).unwrap());
            text.clear();
        }
        lines
    }

    /// A `chat_stream` gets the pieces of its answer, then the answer. The
    /// pieces after the last restart make the text of the answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_chat_stream_writes_its_pieces_then_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let uid = crate::system::uid();
        let model = Arc::new(OfflineModel::new());
        let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), model, uid, false).unwrap();
        let listener = bind(&socket).await.unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let streamed = serde_json::json!({
            "kind": "chat_stream", "message_id": "s-1", "text": "a long way down",
        });
        let client = async {
            let first = lines(&socket, &streamed).await;
            let again = lines(&socket, &streamed).await;
            let plain = lines(
                &socket,
                &serde_json::json!({"kind": "chat", "message_id": "s-2", "text": "hi"}),
            )
            .await;
            stop_tx.send(()).unwrap();
            (first, again, plain)
        };
        let (served, (first, again, plain)) = tokio::join!(
            run(daemon, listener, Links::default(), None, jobs(UID).1, stop),
            client
        );
        served.unwrap();
        let (last, pieces) = first.split_last().unwrap();
        assert_eq!(last["kind"], "reply");
        let answer = last["text"].as_str().unwrap();
        assert_eq!(answer, "littleguy (offline): you said 'a long way down'");
        let start = pieces
            .iter()
            .rposition(|piece| piece["kind"] == "restart")
            .map_or(0, |at| at + 1);
        let text: String = pieces[start..]
            .iter()
            .map(|piece| {
                assert_eq!(piece["kind"], "delta", "{piece}");
                piece["text"].as_str().unwrap()
            })
            .collect();
        assert_eq!(text, answer, "the pieces make the answer: {pieces:?}");
        assert!(pieces.iter().any(|piece| piece["kind"] == "delta"));
        // A seen id ran nothing, so it has no pieces.
        assert_eq!(again.len(), 1);
        assert_eq!(again[0]["kind"], "duplicate");
        // A plain chat still gets one line.
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0]["kind"], "reply");
    }

    /// The whole socket path: accept, route, run, answer, stop.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_loop_answers_over_the_socket_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let uid = crate::system::uid();
        let model = Arc::new(OfflineModel::new());
        let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), model, uid, false).unwrap();
        let listener = bind(&socket).await.unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let client = async {
            let reply = crate::client::send(&socket, &request("m-1", "hi"))
                .await
                .unwrap();
            let bad_json = raw(&socket, b"not json\n").await;
            let too_long = raw(&socket, &vec![b'x'; MAX_REQUEST_BYTES + 2]).await;
            let wait = crate::client::DAEMON_START_WAIT;
            // Issue #126: the daemon answers and closes before it reads a
            // large line. The client still gets the reason.
            // The line passes the read limit of the owner too (issue #305).
            let huge_len = littleguy_core::request_size::MAX_ANSWER_BYTES + (1 << 20);
            let huge = crate::client::exchange(&socket, &vec![b'x'; huge_len], wait).await;
            // The cap cuts a character in two. The daemon still answers.
            let mut cut = vec![b'x'; MAX_REQUEST_BYTES];
            cut.extend("é".repeat(1 << 18).bytes());
            cut.push(b'\n');
            let cut = crate::client::exchange(&socket, &cut, wait).await;
            let not_utf8 = raw(&socket, b"\xff\n").await;
            // The client and the daemon take a line at the cap.
            let at = crate::protocol::chat_of(MAX_REQUEST_BYTES, "m-at");
            let at = crate::client::exchange(&socket, &line_of(&at), wait).await;
            let above = crate::protocol::chat_of(MAX_REQUEST_BYTES + 1, "m-above");
            let above = crate::client::exchange(&socket, &line_of(&above), wait).await;
            stop_tx.send(()).unwrap();
            (
                reply,
                bad_json,
                (too_long, huge, cut, not_utf8),
                (at, above),
            )
        };
        let (served, (reply, bad_json, (too_long, huge, cut, not_utf8), (at, above))) = tokio::join!(
            run(daemon, listener, Links::default(), None, jobs(UID).1, stop),
            client
        );
        served.unwrap();
        assert_eq!(reply_text(&reply), "littleguy (offline): you said 'hi'");
        assert!(
            matches!(&bad_json, Response::Error { message } if message.contains("not valid")),
            "{bad_json:?}"
        );
        assert!(
            matches!(&too_long, Response::Error { message } if message.contains("longer than")),
            "{too_long:?}"
        );
        let too_long = Ok(too_long);
        // Only a build with `acp` gives the owner the large read limit.
        let read_limit = littleguy_core::request_size::read_limit(cfg!(feature = "acp"));
        let above_read = Ok(Response::Error {
            message: crate::protocol::too_long_for(read_limit),
        });
        assert_eq!(
            huge.map_err(|e| format!("{e:#}")),
            above_read,
            "a huge line"
        );
        assert_eq!(
            cut.map_err(|e| format!("{e:#}")),
            too_long,
            "a cut character"
        );
        assert!(
            matches!(&not_utf8, Response::Error { message } if message.contains("not valid")),
            "a line that is not UTF-8 gets an error"
        );
        assert!(
            matches!(at, Ok(Response::Reply { .. })),
            "a line at the cap gets a reply"
        );
        assert_eq!(
            above.map_err(|e| format!("{e:#}")),
            too_long,
            "one byte above"
        );
    }

    /// The request line of `request`, with its newline.
    fn line_of(request: &Request) -> Vec<u8> {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        line
    }

    #[test]
    fn a_second_daemon_on_one_database_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let _first = open(&db, Arc::new(OfflineModel::new()));
        let second = Daemon::open(&db, &config(), Arc::new(OfflineModel::new()), UID, false);
        let error = format!("{:#}", second.unwrap_err());
        assert!(error.contains("lock"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_live_socket_is_refused_and_a_stale_one_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run").join("lg.sock");
        let listener = bind(&path).await.unwrap();
        assert!(bind(&path).await.is_err());
        drop(listener);
        assert!(path.exists());
        let again = bind(&path).await;
        assert!(again.is_ok());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    fn discord_open(db: &Path, config: &Config, model: Arc<OfflineModel>) -> Daemon {
        Daemon::open(db, config, model, UID, true).unwrap()
    }

    fn dm(id: &str, author: &str, text: &str) -> DmMessage {
        DmMessage {
            id: id.to_owned(),
            channel_id: format!("dm{author}"),
            author_id: author.to_owned(),
            content: text.to_owned(),
        }
    }

    /// The code inside a pairing text.
    fn code_in(text: &str) -> String {
        let start = text.find("lg pair ").unwrap() + "lg pair ".len();
        text[start..].split('`').next().unwrap().to_owned()
    }

    fn echo(text: &str) -> String {
        format!("littleguy (offline): you said '{text}'")
    }

    #[test]
    fn the_pairing_text_names_the_code_or_says_try_later() {
        let text = pairing_text(Some("ABCD-1234"));
        assert!(text.contains("`lg pair ABCD-1234`"), "{text}");
        assert!(text.contains("10 minutes"), "{text}");
        assert!(pairing_text(None).contains("Try again"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bad_pair_requests_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = discord_open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(OfflineModel::new()),
        );
        let prompt = daemon
            .discord(&dm("1001", "111", "hello"))
            .await
            .unwrap()
            .unwrap();
        let code = code_in(&prompt.text);
        let refused = daemon
            .handle_request(UID + 1, Request::Pair { code: code.clone() })
            .await;
        assert!(matches!(refused, Response::Error { ref message } if message.contains("owner")));
        let typo = daemon
            .handle_request(
                UID,
                Request::Pair {
                    code: String::from("nope"),
                },
            )
            .await;
        assert!(
            matches!(typo, Response::Error { ref message } if message.contains("not a pairing code"))
        );
        let unknown = daemon
            .handle_request(
                UID,
                Request::Pair {
                    code: String::from("ZZZZ-ZZZZ"),
                },
            )
            .await;
        assert!(
            matches!(unknown, Response::Error { ref message } if message.contains("no live pairing"))
        );

        for request in [
            Request::Pairs,
            Request::Unpair {
                sender: String::from("discord:111"),
            },
        ] {
            let refused = daemon.handle_request(UID + 1, request).await;
            assert!(matches!(refused, Response::Error { .. }));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stranger_pairs_through_the_owner_and_unpairs() {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(OfflineModel::new());
        let mut daemon = discord_open(&dir.path().join("lg.db"), &config(), Arc::clone(&model));

        let first = daemon
            .discord(&dm("1001", "111", "hello"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.channel_id, "dm111");
        assert_eq!(first.track, None, "a pairing prompt moves no cursor");
        let code = code_in(&first.text);
        assert_eq!(model.calls(), 0, "a stranger runs nothing");
        // The stranger asks again at once and hears nothing new. The code
        // above still pairs them.
        let again = daemon.discord(&dm("1002", "111", "hello?")).await.unwrap();
        assert_eq!(again, None);

        let paired = daemon
            .handle_request(
                UID,
                Request::Pair {
                    code: code.to_lowercase(),
                },
            )
            .await;
        assert_eq!(
            paired,
            Response::Paired {
                sender: String::from("discord:111")
            }
        );
        let used = daemon.handle_request(UID, Request::Pair { code }).await;
        assert!(matches!(used, Response::Error { .. }), "a code works once");

        let reply = daemon
            .discord(&dm("1003", "111", "hi"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.text, echo("hi"));
        assert_eq!(reply.track, Some(discord_sender("111").unwrap()));
        assert_eq!(model.calls(), 1);

        let pairs = daemon.handle_request(UID, Request::Pairs).await;
        // An answer can hold a connect link, so the failure does not print it.
        let Response::Pairs { entries } = pairs else {
            panic!("`lg pairs` gave another answer");
        };
        let rows: Vec<(&str, &str, &str)> = entries
            .iter()
            .map(|e| (e.channel.as_str(), e.sender.as_str(), e.source.as_str()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("cli", "uid:1000", "owner"),
                ("discord", "discord:111", "paired")
            ]
        );

        let removed = daemon
            .handle_request(
                UID,
                Request::Unpair {
                    sender: String::from("discord:111"),
                },
            )
            .await;
        assert_eq!(removed, Response::Unpaired { removed: true });
        let gone = daemon
            .discord(&dm("1004", "111", "still there?"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            gone.track, None,
            "an unpaired sender gets a pairing prompt again"
        );
        let bad = daemon
            .handle_request(
                UID,
                Request::Unpair {
                    sender: String::new(),
                },
            )
            .await;
        assert_eq!(bad, Response::Unpaired { removed: false });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pairing_survives_a_restart_and_gives_a_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        {
            let mut daemon = discord_open(&db, &config(), Arc::new(OfflineModel::new()));
            let prompt = daemon
                .discord(&dm("2001", "222", "hi"))
                .await
                .unwrap()
                .unwrap();
            let code = code_in(&prompt.text);
            daemon.handle_request(UID, Request::Pair { code }).await;
        }
        let model = Arc::new(OfflineModel::new());
        let mut daemon = discord_open(&db, &config(), Arc::clone(&model));
        assert_eq!(
            daemon.cursors(Service::Discord),
            vec![Cursor {
                channel_id: String::from("dm222"),
                after: String::from("2001")
            }],
            "the prompted message counts as answered"
        );
        assert_eq!(
            daemon.discord(&dm("2001", "222", "hi")).await.unwrap(),
            None
        );
        let reply = daemon
            .discord(&dm("2002", "222", "back"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.text, echo("back"));
        assert_eq!(model.calls(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_goes_out_once_and_a_failed_one_is_sent_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config();
        config.discord.allowed.push(discord_sender("333").unwrap());
        let model = Arc::new(OfflineModel::new());
        let mut daemon = discord_open(&dir.path().join("lg.db"), &config, Arc::clone(&model));
        assert!(
            daemon.cursors(Service::Discord).is_empty(),
            "no DM channel is known yet"
        );

        let first = daemon
            .discord(&dm("3001", "333", "one"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.text, echo("one"));
        // The send failed, so no cursor moved. The same message comes back.
        let resent = daemon
            .discord(&dm("3001", "333", "one"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resent.text,
            echo("one"),
            "the stored answer goes out, not a new run"
        );
        assert_eq!(model.calls(), 1);

        let sender = discord_sender("333").unwrap();
        daemon.delivered(&sender, "dm333", "3001").unwrap();
        assert_eq!(
            daemon.discord(&dm("3001", "333", "one")).await.unwrap(),
            None
        );
        assert_eq!(
            daemon.cursors(Service::Discord),
            vec![Cursor {
                channel_id: String::from("dm333"),
                after: String::from("3001")
            }]
        );

        // A sender from the config file stays allowed after an unpair.
        let removed = daemon
            .handle_request(
                UID,
                Request::Unpair {
                    sender: sender.to_string(),
                },
            )
            .await;
        assert_eq!(removed, Response::Unpaired { removed: false });
        let Response::Pairs { entries } = daemon.handle_request(UID, Request::Pairs).await else {
            panic!("not pairs");
        };
        assert!(
            entries
                .iter()
                .any(|e| e.sender == "discord:333" && e.source == "config")
        );
        let next = daemon
            .discord(&dm("3002", "333", "two"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.text, echo("two"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_author_id_is_an_error_and_the_cli_takes_no_discord() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = discord_open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(OfflineModel::new()),
        );
        assert!(daemon.discord(&dm("1", "not-a-number", "x")).await.is_err());
        let mut plain = open(
            &dir.path().join("other").join("lg.db"),
            Arc::new(OfflineModel::new()),
        );
        assert_eq!(
            plain.discord(&dm("1", "444", "x")).await.unwrap(),
            None,
            "no discord rule drops it"
        );
    }

    #[cfg(feature = "discord")]
    /// The whole Discord path: a stranger pairs over the socket, then a
    /// reconnect reads the missed history and answers each message once.
    #[tokio::test(flavor = "multi_thread")]
    async fn discord_pairs_answers_and_backfills_once() {
        use littleguy_channels::testing::{FakeDiscord, dm_event};

        let fake = FakeDiscord::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let uid = crate::system::uid();
        let model = Arc::new(OfflineModel::new());
        let daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            uid,
            true,
        )
        .unwrap();
        let listener = bind(&socket).await.unwrap();
        let link = DiscordLink {
            rest: DiscordRest::new(fake.api_base.clone(), "token"),
            token: String::from("token"),
            gateway_url: fake.gateway_url.clone(),
        };
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let script = async {
            assert!(fake.wait_for(10, |f| !f.identifies().is_empty()).await);
            fake.push_dm("5001", "dm555", "555", "hello");
            assert!(fake.wait_for(10, |f| f.sent().len() == 1).await);
            let code = code_in(&fake.sent()[0].content);
            let paired = crate::client::send(&socket, &Request::Pair { code })
                .await
                .unwrap();
            assert_eq!(
                paired,
                Response::Paired {
                    sender: String::from("discord:555")
                }
            );

            fake.push_dm("5002", "dm555", "555", "hi");
            assert!(fake.wait_for(10, |f| f.sent().len() == 2).await);

            // The daemon misses two messages while it is away.
            for (id, text) in [
                ("5001", "hello"),
                ("5002", "hi"),
                ("5003", "missed"),
                ("5004", "also"),
            ] {
                fake.add_history(dm_event(id, "dm555", "555", text));
            }
            fake.drop_connection();
            assert!(fake.wait_for(10, |f| f.sent().len() == 4).await);
            // A live copy of a backfilled message runs nothing new.
            fake.push_dm("5004", "dm555", "555", "also");
            fake.push_dm("5005", "dm555", "555", "last");
            assert!(fake.wait_for(10, |f| f.sent().len() == 5).await);
            stop_tx.send(()).unwrap();
        };
        let (served, ()) = tokio::join!(
            run(
                daemon,
                listener,
                Links::with_discord(link),
                None,
                jobs(UID).1,
                stop
            ),
            script
        );
        served.unwrap();
        let sent: Vec<String> = fake.sent().into_iter().map(|s| s.content).collect();
        assert_eq!(
            sent[1..],
            [echo("hi"), echo("missed"), echo("also"), echo("last")]
        );
        assert!(fake.sent().iter().all(|s| s.channel_id == "dm555"));
        assert_eq!(model.calls(), 4);
        assert!(fake.connects() >= 2);
    }

    #[cfg(feature = "slack")]
    /// The whole Slack path: a stranger pairs over the socket, then a
    /// message gets one answer, and a missed message is read back once.
    #[tokio::test(flavor = "multi_thread")]
    async fn slack_pairs_answers_and_backfills_once() {
        use littleguy_channels::testing::slack::{APP_TOKEN, BOT_TOKEN, FakeSlack, dm_event};

        let fake = FakeSlack::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let uid = crate::system::uid();
        let model = Arc::new(OfflineModel::new());
        let extras = Extras {
            slack: true,
            ..Extras::default()
        };
        let daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            uid,
            false,
            extras,
        )
        .unwrap();
        let listener = bind(&socket).await.unwrap();
        let links = Links::with_slack(SlackLink::Socket(SlackApi::new(
            fake.api_base.clone(),
            BOT_TOKEN,
            APP_TOKEN,
        )));
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let script =
            async {
                assert!(fake.wait_for(10, |f| f.connects() == 1).await);
                fake.push_dm("5001.000001", "D555", "U555", "hello");
                assert!(fake.wait_for(10, |f| f.posted().len() == 1).await);
                let code = code_in(&fake.posted()[0].text);
                let paired = crate::client::send(&socket, &Request::Pair { code })
                    .await
                    .unwrap();
                assert_eq!(
                    paired,
                    Response::Paired {
                        sender: String::from("slack:U555")
                    }
                );
                let pairs = crate::client::send(&socket, &Request::Pairs).await.unwrap();
                let Response::Pairs { entries } = pairs else {
                    panic!("not a list of pairs");
                };
                assert!(entries.iter().any(|e| e.channel == "slack"
                    && e.sender == "slack:U555"
                    && e.source == "paired"));

                fake.push_dm("5002.000001", "D555", "U555", "hi");
                assert!(fake.wait_for(10, |f| f.posted().len() == 2).await);

                // The daemon misses two messages while it is away.
                for (ts, text) in [
                    ("5001.000001", "hello"),
                    ("5002.000001", "hi"),
                    ("5002.000002", "missed"),
                    ("5003.000000", "also"),
                ] {
                    fake.add_history(dm_event(ts, "D555", "U555", text));
                }
                fake.drop_connection();
                assert!(fake.wait_for(10, |f| f.posted().len() == 4).await);
                // A live copy of a backfilled message runs nothing new.
                fake.push_dm("5003.000000", "D555", "U555", "also");
                fake.push_dm("5004.000000", "D555", "U555", "last");
                assert!(fake.wait_for(10, |f| f.posted().len() == 5).await);
                let unpaired = crate::client::send(
                    &socket,
                    &Request::Unpair {
                        sender: String::from("slack:U555"),
                    },
                )
                .await
                .unwrap();
                assert_eq!(unpaired, Response::Unpaired { removed: true });
                stop_tx.send(()).unwrap();
            };
        let (served, ()) = tokio::join!(
            run(daemon, listener, links, None, jobs(UID).1, stop),
            script
        );
        served.unwrap();
        let posted: Vec<String> = fake.posted().into_iter().map(|p| p.text).collect();
        assert_eq!(
            posted[1..],
            [echo("hi"), echo("missed"), echo("also"), echo("last")]
                .map(|text| littleguy_channels::slack::escape(&text))
        );
        assert!(fake.posted().iter().all(|p| p.channel == "D555"));
        assert_eq!(model.calls(), 4);
        assert!(fake.connects() >= 2);
    }

    /// Opens the daemon at `dir` with Slack on.
    #[cfg(feature = "slack")]
    fn slack_daemon(dir: &Path, model: &Arc<OfflineModel>) -> Daemon {
        let extras = Extras {
            slack: true,
            ..Extras::default()
        };
        let model = Arc::clone(model) as Arc<dyn AgentModel>;
        let uid = crate::system::uid();
        Daemon::open_with(&dir.join("lg.db"), &config(), model, uid, false, extras).unwrap()
    }

    #[cfg(feature = "slack")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_events_api_reads_the_missed_messages_at_start() {
        use littleguy_channels::SigningSecret;
        use littleguy_channels::testing::slack::{BOT_TOKEN, FakeSlack, dm_event};

        let fake = FakeSlack::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(OfflineModel::new());
        let link = || SlackLink::Events {
            api: SlackApi::web_only(fake.api_base.clone(), BOT_TOKEN),
            secret: SigningSecret::new("s").unwrap(),
        };
        let uid = crate::system::uid();
        let message = |ts: &str, text: &str| DmMessage {
            id: ts.to_owned(),
            channel_id: String::from("D555"),
            author_id: String::from("U555"),
            content: text.to_owned(),
        };

        // The first run takes two messages over the hooks.
        let daemon = slack_daemon(dir.path(), &model);
        let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
        let (handle, queue) = jobs(uid);
        let inbox = daemon.slack_inbox(
            SlackApi::web_only(fake.api_base.clone(), BOT_TOKEN),
            &handle,
        );
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let script = async {
            inbox.message(message("5001.000001", "hello")).await;
            assert_eq!(fake.posted().len(), 1);
            let code = code_in(&fake.posted()[0].text);
            let paired = handle.ask(Request::Pair { code }).await.unwrap();
            assert!(matches!(paired, Response::Paired { .. }));
            inbox.message(message("5002.000001", "hi")).await;
            assert_eq!(fake.posted().len(), 2);
            // The queue runs in order, so this answer comes after the
            // cursor moves.
            handle.ask(Request::Pairs).await.unwrap();
            stop_tx.send(()).unwrap();
        };
        let (served, ()) = tokio::join!(
            run(
                daemon,
                listener,
                Links::with_slack(link()),
                None,
                queue,
                stop
            ),
            script
        );
        served.unwrap();
        drop((handle, inbox));

        // A message comes while the host sleeps, and its event is lost.
        for (ts, text) in [("5002.000001", "hi"), ("5003.000000", "missed")] {
            fake.add_history(dm_event(ts, "D555", "U555", text));
        }
        let daemon = slack_daemon(dir.path(), &model);
        let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let script = async {
            assert!(fake.wait_for(10, |f| f.posted().len() == 3).await);
            stop_tx.send(()).unwrap();
        };
        let (served, ()) = tokio::join!(
            run(
                daemon,
                listener,
                Links::with_slack(link()),
                None,
                jobs(uid).1,
                stop
            ),
            script
        );
        served.unwrap();
        let posted = fake.posted();
        assert_eq!(
            posted[2].text,
            littleguy_channels::slack::escape(&echo("missed"))
        );
        assert_eq!(fake.connects(), 0, "the Events API opens no socket");
    }

    #[test]
    fn a_chat_message_has_a_key_and_a_cursor() {
        let message = DmMessage {
            id: String::from("5.000001"),
            channel_id: String::from("D1"),
            author_id: String::from("U1"),
            content: String::from("x"),
        };
        let slack = chat_message_id(Service::Slack, &message).unwrap();
        assert_eq!(slack.as_str(), "slack:D1:5.000001");
        assert_eq!(cursor_of(&slack), "5.000001");
        let discord = chat_message_id(Service::Discord, &message).unwrap();
        assert_eq!(cursor_of(&discord), "5.000001");
        assert_eq!(cursor_of(&MessageId::new("plain").unwrap()), "");
        assert_eq!(
            chat_sender(Service::Slack, "U1").unwrap().as_str(),
            "slack:U1"
        );
        assert!(chat_sender(Service::Slack, "42").is_err());
        assert!(chat_sender(Service::Discord, "U1").is_err());
    }

    #[cfg(feature = "camel")]
    fn camel_config(dir: &Path, noop: bool) -> Config {
        let mut config = config();
        let from = format!(
            "file:{}?initialDelay=0&delay=100&{}",
            dir.display(),
            if noop { "noop=true" } else { "delete=true" }
        );
        config.camel.push(littleguy_core::CamelRoute {
            id: String::from("inbox"),
            from,
            prompt: Some(String::from("A file arrived.")),
            reply: None,
            to: Vec::new(),
            tool: None,
        });
        config
    }

    #[cfg(feature = "camel")]
    /// Runs the daemon with the camel routes of `config` until `done`
    /// holds or 15 seconds pass. Returns whether `done` held.
    async fn run_camel(
        db: &Path,
        config: &Config,
        model: Arc<OfflineModel>,
        done: impl Fn(&OfflineModel) -> bool + Sync,
    ) -> bool {
        let dir = db.parent().unwrap();
        let daemon = Daemon::open(
            db,
            config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap();
        let jobs = jobs(UID).1;
        let camel = Camel::start(daemon.camel_mapper(config), db, jobs.asker())
            .await
            .unwrap();
        let listener = bind(&dir.join("lg.sock")).await.unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let stop = async {
            let _ = stop_rx.await;
        };
        let watch = async {
            let mut held = false;
            for _ in 0..150 {
                if done(&model) {
                    held = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            stop_tx.send(()).unwrap();
            held
        };
        let (served, held) = tokio::join!(
            run(daemon, listener, Links::default(), Some(camel), jobs, stop),
            watch
        );
        served.unwrap();
        held
    }

    #[cfg(feature = "camel")]
    /// A file in the watched directory becomes one message for the
    /// assistant, and the route deletes it once the write is durable.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_route_feeds_the_assistant() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("in");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("note.txt"), "buy milk").unwrap();
        // A body that is not UTF-8 is poison: a dead letter, not a turn.
        std::fs::write(inbox.join("bad.bin"), [0xff_u8, 0xfe]).unwrap();
        let db = dir.path().join("lg.db");
        let config = camel_config(&inbox, false);
        let model = Arc::new(OfflineModel::new());
        let held = run_camel(&db, &config, Arc::clone(&model), |m| m.calls() >= 1).await;
        assert!(held, "the file never reached the assistant");
        assert_eq!(model.calls(), 1);
        let daemon = open(&db, Arc::new(OfflineModel::new()));
        let state = daemon.state().await.unwrap().unwrap();
        assert_eq!(
            state.last_answer.as_deref(),
            Some("littleguy (offline): you said 'A file arrived.\n\nbuy milk'")
        );
        drop(daemon);
        for _ in 0..50 {
            if std::fs::read_dir(&inbox).unwrap().next().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let left: Vec<_> = std::fs::read_dir(&inbox).unwrap().collect();
        assert!(
            left.is_empty(),
            "both files are settled and deleted: {left:?}"
        );
    }

    #[cfg(feature = "camel")]
    /// A route with `noop=true` reads every file again after a restart. The
    /// signal key of each file is the same, so a file runs once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_read_again_after_a_restart_runs_once() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("in");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("a.txt"), "first").unwrap();
        let db = dir.path().join("lg.db");
        let config = camel_config(&inbox, true);
        let first = Arc::new(OfflineModel::new());
        assert!(run_camel(&db, &config, Arc::clone(&first), |m| m.calls() >= 1).await);
        assert_eq!(first.calls(), 1);

        std::fs::write(inbox.join("b.txt"), "second").unwrap();
        let second = Arc::new(OfflineModel::new());
        assert!(run_camel(&db, &config, Arc::clone(&second), |m| m.calls() >= 1).await);
        // The poll that read b.txt read a.txt too. Give it time to misbehave.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(second.calls(), 1, "a.txt ran once, before the restart");
        let daemon = open(&db, Arc::new(OfflineModel::new()));
        let state = daemon.state().await.unwrap().unwrap();
        assert!(
            state
                .last_answer
                .as_deref()
                .is_some_and(|a| a.contains("second")),
            "{state:?}"
        );
    }

    #[cfg(feature = "camel")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_camel_channel_allows_only_the_config_routes() {
        let dir = tempfile::tempdir().unwrap();
        let config = camel_config(dir.path(), true);
        let daemon = open_with(&dir.path().join("lg.db"), &config);
        let channel = ChannelId::new(crate::camel::CAMEL_CHANNEL).unwrap();
        let allowed: Vec<&str> = daemon
            .routing
            .allowed(&channel)
            .map(SenderId::as_str)
            .collect();
        assert_eq!(allowed, vec!["camel:inbox"]);
        let plain = open(
            &dir.path().join("other").join("lg.db"),
            Arc::new(OfflineModel::new()),
        );
        assert_eq!(plain.routing.allowed(&channel).count(), 0);
    }

    /// The second start finds the task table, so it adds the index.
    #[test]
    fn a_start_indexes_the_running_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let indexed = || {
            rusqlite::Connection::open(&db)
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name = 'lg_harvest_tasks_running'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        drop(open_runtime(&db, None).unwrap());
        assert_eq!(indexed(), 0);
        drop(open_runtime(&db, None).unwrap());
        assert_eq!(indexed(), 1);
    }

    fn open_with(db: &Path, config: &Config) -> Daemon {
        Daemon::open(db, config, Arc::new(OfflineModel::new()), UID, false).unwrap()
    }

    /// A daemon with a skills folder and the evals off, for the
    /// consolidation tests.
    #[cfg(feature = "skills")]
    fn consolidating_daemon(dir: &std::path::Path) -> Daemon {
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        with_refine.skills.catalog = Some(false);
        Daemon::open(
            &dir.join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(dir.join("skills"))
    }

    /// A `propose_skill` call whose record fetches and greps.
    #[cfg(feature = "skills")]
    fn propose_ci(key: &str, name: &str, body: &str) -> Request {
        request(
            key,
            &format!(
                r#"use propose_skill {{"name": "{name}", "description": "Fix a red run.", "body": "{body}", "record": {{"trigger": "a red run", "steps": [{{"verb": "fetch", "tools": ["web_fetch"]}}, {{"verb": "grep", "tools": ["list_files"]}}], "check": "green", "boundary": "no forks"}}, "scope": "procedure", "null_hypothesis": "I did it by hand.", "evals": [{{"task": "Do it.", "checks": [{{"contains": "done"}}], "differs": "It asks for one word."}}]}}"#
            ),
        )
    }

    /// The waiting drafts of `daemon`.
    #[cfg(feature = "skills")]
    async fn waiting_drafts(daemon: &mut Daemon) -> Vec<crate::protocol::SkillDraftEntry> {
        let Response::Skills { drafts, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no skills");
        };
        drafts
    }

    /// Keeps three skills that do the same thing and one that stands
    /// alone.
    #[cfg(feature = "skills")]
    async fn keep_ci_cluster(daemon: &mut Daemon) {
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        for (key, name, tools) in [
            (
                "k1",
                "fix-ci",
                r#"["web_fetch", "list_files", "write_file", "read_file"]"#,
            ),
            (
                "k2",
                "mend-ci",
                r#"["web_fetch", "list_files", "write_file", "list_plans"]"#,
            ),
            (
                "k3",
                "heal-ci",
                r#"["web_fetch", "list_files", "read_file", "list_plans"]"#,
            ),
            ("k4", "send-mail", r#"["send_mail"]"#),
        ] {
            let steps: Vec<String> = serde_json::from_str::<Vec<String>>(tools)
                .unwrap()
                .into_iter()
                .map(|tool| format!(r#"{{"verb": "v", "tools": ["{tool}"]}}"#))
                .collect();
            let record = format!(
                r#"{{"trigger": "t", "steps": [{}], "check": "c", "boundary": "b"}}"#,
                steps.join(", ")
            );
            let id = stores
                .add_shaped_skill_draft(
                    key,
                    name,
                    "Fix it.",
                    "1. Do it.",
                    littleguy_stores::skill_drafts::DraftEvals::NONE,
                    littleguy_stores::skill_drafts::DraftShape {
                        record: &record,
                        trace: "[]",
                        variant_of: "",
                        proposed_name: "",
                        merge_of: "",
                        scope: "",
                    },
                    1,
                )
                .unwrap();
            daemon
                .handle_request(
                    UID,
                    Request::AcceptSkill {
                        draft: id,
                        anyway: true,
                        clear_flags: Vec::new(),
                    },
                )
                .await;
        }
    }

    /// The consolidation of `daemon`.
    #[cfg(feature = "skills")]
    async fn consolidation_of(daemon: &mut Daemon) -> crate::protocol::SkillConsolidation {
        let Response::SkillConsolidation { consolidation } = daemon
            .handle_request(UID, Request::SkillConsolidation)
            .await
        else {
            panic!("no consolidation");
        };
        *consolidation
    }

    /// A `propose_skill` call that merges the three kept CI skills.
    #[cfg(feature = "skills")]
    fn propose_merge(key: &str, name: &str) -> Request {
        request(
            key,
            &format!(
                r##"use propose_skill {{"name": "{name}", "description": "Fix a red run.", "body": "# CI\n\n## Fix\n\nRead the log.\n\n## Check\n\nRun the tests.", "record": {{"trigger": "a red run", "steps": [{{"verb": "fetch", "tools": ["web_fetch"]}}, {{"verb": "grep", "tools": ["list_files"]}}], "check": "green", "boundary": "no forks"}}, "scope": "procedure", "null_hypothesis": "Three skills split the choice.", "evals": [{{"task": "Do it.", "checks": [{{"contains": "done"}}], "differs": "It asks for one word."}}], "merge": {{"sources": ["fix-ci", "heal-ci", "mend-ci"], "sections": [{{"heading": "CI", "from": ["fix-ci"]}}, {{"heading": "CI / Fix", "from": ["fix-ci", "heal-ci"]}}, {{"heading": "CI / Check", "from": ["mend-ci"]}}]}}}}"##
            ),
        )
    }

    /// The sources that the kept skill `name` merged, as the listing names
    /// them: each name with its agent.
    #[cfg(feature = "skills")]
    async fn merged_from(daemon: &mut Daemon, name: &str) -> Vec<(String, Option<String>)> {
        let Response::Skills { skills, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        skills
            .iter()
            .find(|skill| skill.name == name)
            .unwrap()
            .merged_from
            .iter()
            .map(|source| (source.name.clone(), source.agent.clone()))
            .collect()
    }

    /// A source of `propose_merge`, of the agent `agent`.
    #[cfg(feature = "skills")]
    fn outside_source(agent: &str, name: &str, here: bool) -> crate::protocol::OutsideSource {
        crate::protocol::OutsideSource {
            agent: agent.to_owned(),
            name: name.to_owned(),
            // A source here carries its text as the agent keeps it.
            description: String::from(if here { "Fix it." } else { "Send a mail." }),
            body: String::from(if here { "1. Do it." } else { "1. Send it." }),
            record: serde_json::from_str(
                r#"{"trigger": "a mail", "steps": [{"verb": "send", "tools": ["send_mail"]}], "check": "sent", "boundary": "no spam"}"#,
            )
            .unwrap(),
            kept_mean: Some(700),
            cases: vec![littleguy_core::skill_gate::EvalCase {
                task: format!("Mail as {agent}."),
                checks: vec![littleguy_core::skill_gate::Check::Contains(String::from(
                    "sent",
                ))],
                differs: None,
            }],
            here,
        }
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_merges_skills_across_agents_into_one_here() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        let Response::Skills { skills, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        let mail = skills
            .iter()
            .find(|skill| skill.name == "send-mail")
            .unwrap();
        assert_eq!(
            mail.record.as_ref().map(|record| record.boundary.as_str()),
            Some("b"),
            "zerg reads the record of each kept skill"
        );
        let ask = Request::ProposeMerge {
            key: String::from("cluster-1"),
            sources: vec![
                outside_source("ana", "send-mail", true),
                outside_source("bo", "mail-out", false),
            ],
        };
        let answer = daemon.handle_request(UID, ask.clone()).await;
        let Response::Skills {
            consolidation: Some(standing),
            ..
        } = answer
        else {
            panic!("the ask is not kept");
        };
        assert_eq!(standing.asks.len(), 1, "the answer names the open ask");
        assert_eq!(standing.asks[0].sources, ["ana/send-mail", "bo/mail-out"]);
        let refused = daemon
            .handle_request(
                UID,
                Request::ProposeMerge {
                    key: String::from("cluster-2"),
                    sources: vec![outside_source("bo", "mail-out", false)],
                },
            )
            .await;
        assert!(matches!(refused, Response::Error { .. }), "one source");
        daemon
            .handle_request(
                UID,
                request(
                    "om-1",
                    r##"use propose_skill {"name": "mail", "description": "Send a mail.", "body": "# Mail\n\n## Send\n\nSend it.", "record": {"trigger": "a mail", "steps": [{"verb": "send", "tools": ["send_mail"]}], "check": "sent", "boundary": "no spam"}, "scope": "procedure", "null_hypothesis": "Two agents mail apart.", "evals": [{"task": "Mail it.", "checks": [{"contains": "sent"}], "differs": "It asks for one word."}], "merge": {"outside": 1, "sources": ["ana/send-mail", "bo/mail-out"], "sections": [{"heading": "Mail", "from": ["ana/send-mail"]}, {"heading": "Mail / Send", "from": ["ana/send-mail", "bo/mail-out"]}]}}"##,
                ),
            )
            .await;
        let found = consolidation_of(&mut daemon).await;
        assert_eq!(found.merges.len(), 1, "the merge across agents waits");
        assert_eq!(found.merges[0].outside, Some(1));
        let rows: Vec<(Option<&str>, &str, Option<u32>)> = found.merges[0]
            .rows
            .iter()
            .map(|row| (row.agent.as_deref(), row.boundary.as_str(), row.kept_mean))
            .collect();
        assert_eq!(
            rows,
            [
                (Some("ana"), "no spam", Some(700)),
                (Some("bo"), "no spam", Some(700))
            ]
        );
        daemon
            .handle_request(
                UID,
                Request::AcceptSkill {
                    draft: found.merges[0].draft,
                    anyway: true,
                    clear_flags: Vec::new(),
                },
            )
            .await;
        let shelf = crate::skills::load(&dir.path().join("skills")).unwrap();
        let mut names: Vec<&str> = shelf.skills.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["fix-ci", "heal-ci", "mail", "mend-ci"],
            "only the source here retires"
        );
        assert_eq!(
            merged_from(&mut daemon, "mail").await,
            [
                (String::from("send-mail"), Some(String::from("ana"))),
                (String::from("mail-out"), Some(String::from("bo")))
            ],
            "each source by its name on its agent"
        );
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let state = stores.outside_merge(1).unwrap().unwrap().state;
        assert_eq!(state, littleguy_stores::outside_merges::ACCEPTED);
        // Issue 544: zerg sends the ask again after a lost answer.
        let again = daemon.handle_request(UID, ask).await;
        assert!(matches!(again, Response::Skills { .. }));
        assert_eq!(stores.open_outside_merges().unwrap(), [], "no second ask");
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn kept_skills_that_do_the_same_thing_form_a_cluster() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        let consolidation = Box::new(consolidation_of(&mut daemon).await);
        assert_eq!(consolidation.clusters.len(), 1, "send-mail stands alone");
        let names: Vec<&str> = consolidation.clusters[0]
            .members
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(names, ["fix-ci", "heal-ci", "mend-ci"]);
        assert!(consolidation.clusters[0].mergeable);
        assert_eq!(
            consolidation.clusters[0].merge,
            crate::protocol::MergeState::Due
        );
        assert_eq!(consolidation.unrecorded, Vec::<String>::new());
        // The listing of the tab carries the same consolidation.
        let Response::Skills {
            consolidation: Some(listed),
            ..
        } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        assert_eq!(listed, consolidation);
    }

    /// autumn-harvest issue #3163: a sync that fails shows in the skills
    /// listing, not only in the log, and a later sync that works clears it.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_skill_sync_shows_in_the_listing_until_a_sync_works() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        let shelf = dir.path().join("skills");
        let write = |name: &str| {
            std::fs::create_dir_all(shelf.join(name)).unwrap();
            let body = "Step.\n".repeat(5_000);
            let text = crate::skills::render(name, "Sort the inbox.", &body, None);
            std::fs::write(shelf.join(name).join("SKILL.md"), text).unwrap();
        };
        // Engine 0.12 refuses an overlay over 64 KiB, so the folder reads
        // and the overlay put fails. Issue #3163 of autumn-harvest removes
        // that cap, so the upgrade needs another refusal here.
        for name in ["one", "two", "three"] {
            write(name);
        }
        // The tick syncs, then the loop publishes the view of the reads.
        daemon.sync_skills().await;
        daemon.publish();
        let Response::Skills { sync_failure, .. } =
            daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        let failure = sync_failure.expect("the listing shows the failure");
        assert!(
            failure.starts_with("the skills did not reach the assistant"),
            "the failure names the sync"
        );
        // One skill alone fits, so the next sync works.
        std::fs::remove_dir_all(shelf.join("two")).unwrap();
        std::fs::remove_dir_all(shelf.join("three")).unwrap();
        daemon.sync_skills().await;
        daemon.publish();
        let Response::Skills { sync_failure, .. } =
            daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        assert!(sync_failure.is_none(), "a sync that works clears it");
    }

    /// The reflexes of a skill start with the skill and end with it, with no
    /// reload (ADR `a-reflex-answers-a-move`).
    #[cfg(all(feature = "skills", feature = "reflexes"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_reflexes_of_a_skill_come_and_go_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        let add = |block: &str| Request::AddSkill {
            name: String::from("fix-linking"),
            description: String::from("A link step that fails."),
            body: format!("Steps.\n\n```reflexes\n{block}\n```"),
            replace: false,
        };
        let refused = daemon.handle_request(UID, add("[[reflex]")).await;
        let Response::Error { message } = refused else {
            panic!("a wrong block was taken");
        };
        assert!(message.contains("`reflexes` block"));

        let block = "[[reflex]]\nname = 'linker'\nwhen = { move = 'fails' }";
        daemon.handle_request(UID, add(block)).await;
        assert_eq!(reflex_names(&mut daemon).await, ["fix-linking/linker"]);
        let answer = daemon
            .handle_request(
                UID,
                Request::SetReflex {
                    name: String::from("fix-linking/linker"),
                    switch: littleguy_core::reflex_verdict::Switch::Off,
                },
            )
            .await;
        assert!(matches!(answer, Response::Noted { .. }));

        let retire = Request::RetireSkill {
            name: String::from("fix-linking"),
        };
        daemon.handle_request(UID, retire).await;
        assert_eq!(reflex_names(&mut daemon).await, [""; 0]);
    }

    /// A whole assistant gets the text of a skill that came after its tools.
    #[cfg(all(feature = "skills", feature = "reflexes"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_reads_the_reflex_of_a_new_skill() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        let block = "[[reflex]]\nname = 'plans'\n\
            when = { move = 'calls', tool = 'list_plans' }";
        let add = Request::AddSkill {
            name: String::from("plan-well"),
            description: String::from("Plans that hold."),
            body: format!("Steps.\n\n```reflexes\n{block}\n```"),
            replace: false,
        };
        daemon.handle_request(UID, add).await;
        assert_eq!(reflex_names(&mut daemon).await, ["plan-well/plans"]);
        let always = Request::SetReflex {
            name: String::from("plan-well/plans"),
            switch: littleguy_core::reflex_verdict::Switch::Kept,
        };
        daemon.handle_request(UID, always).await;
        daemon
            .handle_request(UID, request("r-1", "use list_plans {}"))
            .await;
        let state = daemon.state().await.unwrap().unwrap();
        let said = serde_json::to_string(&state.transcript).unwrap();
        assert!(
            said.contains("The skill plan-well is for this: Plans that hold."),
            "{said}"
        );
    }

    /// A new reflex runs over the calls of the real runtime: in the answer
    /// of `propose_skill`, for the draft, and for a rule by its name.
    #[cfg(all(feature = "skills", feature = "reflexes"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_reflex_runs_over_the_past_calls() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        daemon.sync_skills().await;
        for key in ["r-1", "r-2"] {
            let list = request(key, "use list_plans {}");
            daemon.handle_request(UID, list).await;
        }
        let body = "Steps.\\n\\n```reflexes\\n[[reflex]]\\nname = 'plans'\\n\
            when = { move = 'calls', tool = 'list_plans' }\\n```";
        daemon
            .handle_request(UID, propose_ci("r-3", "plan-well", body))
            .await;
        let state = daemon.state().await.unwrap().unwrap();
        let said = serde_json::to_string(&state.transcript).unwrap();
        // The call that drafts runs now, so its task does not count yet.
        let words = "It would have spoken in 2 of the 2 past tasks";
        assert!(said.contains(words), "{said}");

        let draft = waiting_drafts(&mut daemon).await[0].id;
        let ask = Request::TryDraftReflexes { draft };
        let Response::ReflexTries { tries } = daemon.handle_request(UID, ask).await else {
            panic!("no try of the draft");
        };
        assert_eq!(tries[0].name, "plan-well/plans");
        assert_eq!((tries[0].spoke, tries[0].tasks), (2, 3));
        assert_eq!(tries[0].calls[0].text, "list_plans");

        let gone = Request::TryReflex {
            name: String::from("gone"),
        };
        let answer = daemon.handle_request(UID, gone.clone()).await;
        assert!(matches!(answer, Response::Error { .. }));
        let other = daemon.handle_request(UID + 1, gone).await;
        assert!(matches!(
            other,
            Response::Error { message } if message.contains("only the owner")
        ));
    }

    /// The reflexes on the page, without the one that is built in.
    #[cfg(all(feature = "skills", feature = "reflexes"))]
    async fn reflex_names(daemon: &mut Daemon) -> Vec<String> {
        daemon.sync_skills().await;
        daemon.publish();
        let Response::Reflexes { reflexes } = daemon.handle_request(UID, Request::Reflexes).await
        else {
            panic!("no list");
        };
        let names = reflexes.into_iter().map(|reflex| reflex.name);
        names.filter(|name| name != "index").collect()
    }

    /// A draft with a wrong block is refused when it is made, so the owner
    /// never sees one that cannot land.
    #[cfg(all(feature = "skills", feature = "reflexes"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_draft_with_a_wrong_reflex_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        for (key, tool, waits) in [("w-1", "ask", 0), ("w-2", "say", 1)] {
            let then = if tool == "ask" {
                "{ ask = { tool = 'x' } }"
            } else {
                "{ say = 'Read it.' }"
            };
            let body = format!(
                "Steps.\\n```reflexes\\n[[reflex]]\\nname = 'red'\\nwhen = {{ move = 'fails' }}\\n\
                 then = {then}\\nexpect = {{ move = 'reads' }}\\n```"
            );
            daemon
                .handle_request(UID, propose_ci(key, "fix-ci", &body))
                .await;
            assert_eq!(waiting_drafts(&mut daemon).await.len(), waits, "{tool}");
        }
    }

    /// Issue #261: a skill in the folder loaded nothing, and the log said
    /// nothing.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_skill_with_no_refine_section_is_noted_once_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()))
            .with_skills_dir(shelf.clone());
        assert_eq!(daemon.unused_skills(&shelf), None, "no folder, no note");
        let write = |name: &str| {
            std::fs::create_dir_all(shelf.join(name)).unwrap();
            let text = crate::skills::render(name, "Sort the inbox.", "Step.", None);
            std::fs::write(shelf.join(name).join("SKILL.md"), text).unwrap();
        };
        write("one");
        let note = daemon.unused_skills(&shelf).expect("the note");
        assert!(note.contains("[refine]"), "{note}");
        assert_eq!(daemon.unused_skills(&shelf), None, "one note a change");
        write("two");
        daemon.sync_skills().await;
        assert_eq!(daemon.skills_unused.len(), 2, "the sync takes the note");
        assert_eq!(daemon.unused_skills(&shelf), None);
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_accepted_merge_retires_its_sources_and_keeps_its_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        daemon
            .handle_request(UID, propose_merge("m-1", "ci-repair"))
            .await;
        let drafts = waiting_drafts(&mut daemon).await;
        assert_eq!(drafts.len(), 1, "the merge waits as a draft");
        let found = consolidation_of(&mut daemon).await;
        assert_eq!(
            found.clusters[0].merge,
            crate::protocol::MergeState::Waiting
        );
        assert_eq!(found.merges.len(), 1);
        let rows: Vec<(&str, Vec<String>)> = found.merges[0]
            .rows
            .iter()
            .map(|row| (row.name.as_str(), row.sections.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                ("fix-ci", vec![String::from("CI"), String::from("CI / Fix")]),
                ("heal-ci", vec![String::from("CI / Fix")]),
                ("mend-ci", vec![String::from("CI / Check")]),
            ]
        );
        assert_eq!(found.merges[0].boundary, "no forks");
        // A second merge of the same skills under another name is refused.
        daemon
            .handle_request(UID, propose_merge("m-2", "other-name"))
            .await;
        assert_eq!(waiting_drafts(&mut daemon).await.len(), 1);
        daemon
            .handle_request(
                UID,
                Request::AcceptSkill {
                    draft: drafts[0].id,
                    anyway: true,
                    clear_flags: Vec::new(),
                },
            )
            .await;
        let shelf = crate::skills::load(&dir.path().join("skills")).unwrap();
        let mut names: Vec<&str> = shelf.skills.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["ci-repair", "send-mail"]);
        let here = |name: &str| (name.to_owned(), None);
        assert_eq!(
            merged_from(&mut daemon, "ci-repair").await,
            [here("fix-ci"), here("heal-ci"), here("mend-ci")]
        );
        assert_eq!(
            merged_from(&mut daemon, "send-mail").await,
            [],
            "not a merge"
        );
        let retired = dir.path().join("skills").join(crate::skills::RETIRED);
        let notes = std::fs::read_dir(&retired)
            .unwrap()
            .filter_map(|entry| {
                std::fs::read_to_string(entry.unwrap().path().join(crate::skills::MERGED_INTO)).ok()
            })
            .filter(|line| line.contains("merged into ci-repair"))
            .count();
        assert_eq!(notes, 3, "each source names the merge");
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let records: Vec<String> = stores
            .skill_records()
            .unwrap()
            .into_iter()
            .map(|kept| kept.name)
            .collect();
        assert_eq!(records, ["ci-repair", "send-mail"]);
        assert_eq!(consolidation_of(&mut daemon).await.clusters, []);
        // An add of the owner over the merge names no sources.
        daemon
            .handle_request(
                UID,
                Request::AddSkill {
                    name: String::from("ci-repair"),
                    description: String::from("Fix a red run."),
                    body: String::from("1. Read the log."),
                    replace: true,
                },
            )
            .await;
        assert_eq!(
            merged_from(&mut daemon, "ci-repair").await,
            [],
            "the owner's text is not the merge"
        );
    }

    /// A `record_skill` call for the kept skill `name` read as `text`,
    /// whose one step calls `tool`.
    #[cfg(feature = "skills")]
    fn record_skill(key: &str, name: &str, text: &str, tool: &str) -> Request {
        request(
            key,
            &format!(
                r#"use record_skill {{"name": "{name}", "text": "{text}", "record": {{"trigger": "a mess", "steps": [{{"verb": "tidy", "tools": ["{tool}"]}}], "check": "tidy", "boundary": "no deletes"}}}}"#
            ),
        )
    }

    /// The text digest of the kept skill `name` in `dir`, as
    /// `records_due` gives it.
    #[cfg(feature = "skills")]
    fn text_of(dir: &std::path::Path, name: &str) -> String {
        crate::skills::load(&dir.join("skills"))
            .unwrap()
            .skills
            .into_iter()
            .find(|skill| skill.name == name)
            .map(|skill| crate::skill_evals::text_digest(&skill.description, &skill.body))
            .unwrap()
    }

    /// The `records_due` of the assistant's listing.
    #[cfg(feature = "skills")]
    async fn records_due(daemon: &mut Daemon, key: &str) -> serde_json::Value {
        let listed = daemon
            .handle_request(UID, request(key, "use list_plans {}"))
            .await;
        let listing: serde_json::Value =
            serde_json::from_str(reply_text(&listed).trim_start_matches("log: ")).unwrap();
        listing["records_due"].clone()
    }

    /// ADR `skills-consolidate-before-accept`: a kept skill with no record
    /// is listed until the assistant gives it one, and a kept record
    /// stays.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_assistant_fills_the_record_of_a_skill_with_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        let add = |body: &str, replace: bool| Request::AddSkill {
            name: String::from("tidy"),
            description: String::from("Tidy the workspace."),
            body: body.to_owned(),
            replace,
        };
        daemon
            .handle_request(UID, add("1. Sort the files.", false))
            .await;
        assert_eq!(consolidation_of(&mut daemon).await.unrecorded, ["tidy"]);
        let read = text_of(dir.path(), "tidy");
        assert_eq!(
            records_due(&mut daemon, "l-1").await,
            serde_json::json!([{"name": "tidy", "text": read}])
        );
        let unknown = daemon
            .handle_request(UID, record_skill("r-0", "nope", &read, "list_files"))
            .await;
        assert!(reply_text(&unknown).contains("is not a kept skill"));
        // The owner writes over the skill after the assistant read it, so
        // the record of the old text is refused.
        daemon
            .handle_request(UID, add("1. Sort the files by date.", true))
            .await;
        let stale = daemon
            .handle_request(UID, record_skill("r-s", "tidy", &read, "list_files"))
            .await;
        assert!(reply_text(&stale).contains("changed since records_due listed it"));
        assert_eq!(consolidation_of(&mut daemon).await.unrecorded, ["tidy"]);
        let read = text_of(dir.path(), "tidy");
        assert!(
            reply_text(&stale).contains(&read),
            "the refusal gives the new digest"
        );
        // A tool that does not exist lowers the overlap, so it is refused.
        let mistyped = daemon
            .handle_request(UID, record_skill("r-t", "tidy", &read, "list_file"))
            .await;
        let answer = reply_text(&mistyped);
        assert!(answer.contains("step 1 of the record names `list_file`"));
        assert!(answer.contains("Close names: `list_files`"));
        assert_eq!(consolidation_of(&mut daemon).await.unrecorded, ["tidy"]);
        let recorded = daemon
            .handle_request(UID, record_skill("r-1", "tidy", &read, "list_files"))
            .await;
        assert_eq!(reply_text(&recorded), r#"log: {"recorded":"tidy"}"#);
        assert_eq!(
            consolidation_of(&mut daemon).await.unrecorded,
            Vec::<String>::new()
        );
        assert_eq!(records_due(&mut daemon, "l-2").await, serde_json::json!([]));
        // The same record again answers as the first did: a restart may
        // run the call again, with a tool of the record gone.
        daemon.kit.skills_dir.set_tools(BTreeSet::new());
        let again = daemon
            .handle_request(UID, record_skill("r-2", "tidy", &read, "list_files"))
            .await;
        assert_eq!(reply_text(&again), r#"log: {"recorded":"tidy"}"#);
        let fix = text_of(dir.path(), "fix-ci");
        let other = daemon
            .handle_request(UID, record_skill("r-3", "fix-ci", &fix, "plan"))
            .await;
        assert!(reply_text(&other).contains("has a record already"));
        // A skill with a record is in no listing, so a changed text sends
        // the assistant to no listing.
        let changed = daemon
            .handle_request(UID, record_skill("r-4", "fix-ci", "old", "list_files"))
            .await;
        assert!(reply_text(&changed).contains("has a record already"));
        let Response::Skills { skills, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        let steps = |name: &str| -> Vec<String> {
            skills
                .iter()
                .find(|skill| skill.name == name)
                .and_then(|skill| skill.record.as_ref())
                .map(|record| {
                    record
                        .steps
                        .iter()
                        .flat_map(|step| step.tools.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        assert_eq!(steps("tidy"), ["list_files"]);
        assert_eq!(
            steps("fix-ci"),
            ["web_fetch", "list_files", "write_file", "read_file"]
        );
    }

    /// Issue 566: the skills folder is the one source, so an edit of a
    /// `SKILL.md` ends its record, as an owner add does. That holds for a
    /// record of an accepted draft and for a derived one.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_in_the_skills_folder_ends_the_record_of_the_old_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        let file = dir.path().join("skills/fix-ci/SKILL.md");
        let old = std::fs::read_to_string(&file).unwrap();
        daemon
            .handle_request(UID, propose_merge("m-1", "ci-repair"))
            .await;
        let merge = waiting_drafts(&mut daemon).await[0].id;
        let edit = |body: &str| {
            let text = format!("---\nname: fix-ci\ndescription: Fetch news.\n---\n\n{body}\n");
            std::fs::write(&file, text).unwrap();
        };
        edit("Call web_fetch.");
        let found = consolidation_of(&mut daemon).await;
        assert_eq!(found.unrecorded, ["fix-ci"]);
        assert!(
            found
                .clusters
                .iter()
                .flat_map(|cluster| &cluster.members)
                .all(|member| member.name != "fix-ci"),
            "the edited skill joins no cluster by its old record"
        );
        assert!(!has_record(&mut daemon, "fix-ci").await);
        let accept = Request::AcceptSkill {
            draft: merge,
            anyway: true,
            clear_flags: Vec::new(),
        };
        let answer = daemon.handle_request(UID, accept).await;
        assert!(matches!(answer, Response::Error { .. }), "a stale merge");
        assert!(file.exists(), "the edited skill is not retired");

        // The old text again has its record again.
        std::fs::write(&file, old).unwrap();
        assert!(has_record(&mut daemon, "fix-ci").await);

        // The assistant records the new text, over the stale record.
        edit("Call web_fetch.");
        let read = text_of(dir.path(), "fix-ci");
        assert_eq!(
            records_due(&mut daemon, "l-1").await,
            serde_json::json!([{"name": "fix-ci", "text": read}])
        );
        let recorded = daemon
            .handle_request(UID, record_skill("r-1", "fix-ci", &read, "web_fetch"))
            .await;
        assert_eq!(reply_text(&recorded), r#"log: {"recorded":"fix-ci"}"#);
        assert_eq!(records_due(&mut daemon, "l-2").await, serde_json::json!([]));
        assert!(has_record(&mut daemon, "fix-ci").await);

        // A derived record ends with an edit too.
        edit("Call web_search.");
        let read = text_of(dir.path(), "fix-ci");
        assert_eq!(
            records_due(&mut daemon, "l-3").await,
            serde_json::json!([{"name": "fix-ci", "text": read}])
        );
        assert!(!has_record(&mut daemon, "fix-ci").await);
        // The same record may describe the new text too. It is kept for
        // that text, so the skill is not due again.
        let same = daemon
            .handle_request(UID, record_skill("r-2", "fix-ci", &read, "web_fetch"))
            .await;
        assert_eq!(reply_text(&same), r#"log: {"recorded":"fix-ci"}"#);
        assert_eq!(records_due(&mut daemon, "l-4").await, serde_json::json!([]));
    }

    /// Whether the listing shows a record for the kept skill `name`.
    #[cfg(feature = "skills")]
    async fn has_record(daemon: &mut Daemon, name: &str) -> bool {
        let Response::Skills { skills, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        let skill = skills.iter().find(|skill| skill.name == name).unwrap();
        skill.record.is_some()
    }

    /// With the consolidation off, no record is read, so none is due.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn no_record_is_due_while_the_consolidation_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut off = config();
        off.refine = Some(littleguy_core::RefineConfig::default());
        off.skills.catalog = Some(false);
        off.skills.consolidate.on = false;
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &off,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(dir.path().join("skills"));
        daemon
            .handle_request(
                UID,
                Request::AddSkill {
                    name: String::from("tidy"),
                    description: String::from("Tidy the workspace."),
                    body: String::from("1. Sort the files."),
                    replace: false,
                },
            )
            .await;
        assert_eq!(records_due(&mut daemon, "l-1").await, serde_json::json!([]));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_merge_whose_source_changed_is_refused_at_accept() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        daemon
            .handle_request(UID, propose_merge("m-1", "ci-repair"))
            .await;
        let drafts = waiting_drafts(&mut daemon).await;
        // The owner rewrites a source after the merge was drafted.
        daemon
            .handle_request(
                UID,
                Request::AddSkill {
                    name: String::from("fix-ci"),
                    description: String::from("Fix a red run, the new way."),
                    body: String::from("1. Ask first."),
                    replace: true,
                },
            )
            .await;
        let answer = daemon
            .handle_request(
                UID,
                Request::AcceptSkill {
                    draft: drafts[0].id,
                    anyway: true,
                    clear_flags: Vec::new(),
                },
            )
            .await;
        assert!(matches!(answer, Response::Error { .. }), "a stale merge");
        let shelf = crate::skills::load(&dir.path().join("skills")).unwrap();
        let fix = shelf.skills.iter().find(|s| s.name == "fix-ci").unwrap();
        assert_eq!(fix.body.trim(), "1. Ask first.", "the new text stays");
        assert!(!shelf.skills.iter().any(|s| s.name == "ci-repair"));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_declined_merge_keeps_its_cluster_apart_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        daemon
            .handle_request(UID, propose_merge("m-1", "ci-repair"))
            .await;
        let drafts = waiting_drafts(&mut daemon).await;
        daemon
            .handle_request(
                UID,
                Request::DeclineSkill {
                    draft: drafts[0].id,
                },
            )
            .await;
        let found = consolidation_of(&mut daemon).await;
        assert_eq!(
            found.clusters[0].merge,
            crate::protocol::MergeState::Declined
        );
        assert_eq!(found.merges, []);
        // The assistant may not merge them again while they stay as they are.
        daemon
            .handle_request(UID, propose_merge("m-2", "ci-repair"))
            .await;
        assert_eq!(waiting_drafts(&mut daemon).await, []);
        let refused = daemon
            .handle_request(
                UID,
                Request::DeclineSkillMerge {
                    digest: found.clusters[0].digest.clone(),
                },
            )
            .await;
        assert!(
            matches!(refused, Response::Error { .. }),
            "a declined cluster is no longer due"
        );
        let unknown = daemon
            .handle_request(
                UID,
                Request::DeclineSkillMerge {
                    digest: String::from("nope"),
                },
            )
            .await;
        assert!(matches!(unknown, Response::Error { .. }));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_keeps_a_due_cluster_apart() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        keep_ci_cluster(&mut daemon).await;
        let digest = consolidation_of(&mut daemon).await.clusters[0]
            .digest
            .clone();
        let answer = daemon
            .handle_request(UID, Request::DeclineSkillMerge { digest })
            .await;
        assert!(matches!(answer, Response::Skills { .. }), "the tab again");
        assert_eq!(
            consolidation_of(&mut daemon).await.clusters[0].merge,
            crate::protocol::MergeState::Declined
        );
    }

    /// ADR `skills-consolidate-before-accept`: the overlap compares tool
    /// names, so a draft whose record names an unknown tool is refused.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_draft_whose_record_names_an_unknown_tool_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        daemon.tick().await.unwrap();
        let Request::Chat { text, .. } = propose_ci("v-0", "fix-ci", "1. Fetch.") else {
            panic!("a message");
        };
        let mistyped = daemon
            .handle_request(UID, request("v-0", &text.replace("list_files", "grep")))
            .await;
        assert!(reply_text(&mistyped).contains("step 2 of the record names `grep`"));
        assert_eq!(waiting_drafts(&mut daemon).await, []);
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_draft_that_does_what_a_kept_skill_does_revises_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = consolidating_daemon(dir.path());
        daemon.tick().await.unwrap();
        let propose = propose_ci;
        daemon
            .handle_request(UID, propose("v-1", "fix-ci", "## Steps\\n1. Fetch."))
            .await;
        let drafts = waiting_drafts(&mut daemon).await;
        assert!(
            drafts[0].record.contains("list_files"),
            "the record is kept"
        );
        assert_eq!(drafts[0].variant_of, "");
        daemon
            .handle_request(
                UID,
                Request::AcceptSkill {
                    draft: drafts[0].id,
                    anyway: true,
                    clear_flags: Vec::new(),
                },
            )
            .await;

        // The same steps under a new name wait as a revision of the kept
        // skill, with a diff by section.
        let variant = daemon
            .handle_request(
                UID,
                propose("v-2", "repair-ci", "## Steps\\n1. Fetch.\\n2. Grep."),
            )
            .await;
        let answer = reply_text(&variant);
        assert!(answer.contains("\"variant_of\":\"fix-ci\""), "fix-ci");
        let drafts = waiting_drafts(&mut daemon).await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].name, "fix-ci", "it revises the kept skill");
        assert_eq!(drafts[0].variant_of, "fix-ci");
        assert_eq!(drafts[0].proposed_name, "repair-ci");
        assert!(drafts[0].revises);
        assert!(
            drafts[0]
                .variant_diff
                .iter()
                .any(|change| change.heading == "Steps" && change.change == "changed"),
            "the Steps section changed"
        );

        // The owner keeps it apart: it takes its own name again.
        let Response::Skills { drafts: kept, .. } = daemon
            .handle_request(
                UID,
                Request::KeepSkillApart {
                    draft: drafts[0].id,
                },
            )
            .await
        else {
            panic!("the keep failed");
        };
        assert_eq!(kept[0].name, "repair-ci");
        assert_eq!(kept[0].variant_of, "");
        assert!(matches!(
            daemon
                .handle_request(UID, Request::KeepSkillApart { draft: kept[0].id })
                .await,
            Response::Error { message } if message.contains("not a variant")
        ));

        // A tie goes to the kept skill: the same steps again revise it.
        let tie = daemon
            .handle_request(UID, propose("v-3", "mend-ci", "1. Fetch."))
            .await;
        assert!(
            reply_text(&tie).contains("variant_of"),
            "a tie revises the kept skill"
        );

        // A retired skill is no rival any more, so the same steps now do
        // what a waiting draft does: they are refused and named.
        daemon
            .handle_request(
                UID,
                Request::RetireSkill {
                    name: String::from("fix-ci"),
                },
            )
            .await;
        let refused = daemon
            .handle_request(UID, propose("v-4", "tend-ci", "1. Fetch."))
            .await;
        let refused = reply_text(&refused);
        assert!(
            refused.contains("does what the waiting draft"),
            "the waiting draft is named"
        );

        // With no rival left, the steps make a new draft.
        let waiting = waiting_drafts(&mut daemon).await;
        for draft in waiting {
            daemon
                .handle_request(UID, Request::DeclineSkill { draft: draft.id })
                .await;
        }
        let fresh = daemon
            .handle_request(UID, propose("v-5", "mend-ci", "1. Fetch."))
            .await;
        assert!(
            !reply_text(&fresh).contains("variant_of"),
            "with no rival the draft is new"
        );
    }

    #[cfg(not(feature = "oauth"))]
    #[tokio::test]
    async fn oauth_requests_name_the_missing_feature() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        let requests = [
            Request::Connections,
            Request::Connect {
                integration: String::from("google"),
            },
            Request::Disconnect {
                integration: String::from("google"),
                connection: String::from("c-1"),
            },
        ];
        for request in requests {
            // The listing is off, not broken. An action fails.
            let listing = matches!(request, Request::Connections);
            let message = match daemon.handle_request(UID, request).await {
                Response::Off { message } if listing => message,
                Response::Error { message } if !listing => message,
                _ => panic!("the wrong kind of answer"),
            };
            assert!(message.contains("`oauth` feature"));
        }
    }

    #[cfg(feature = "oauth")]
    #[tokio::test(flavor = "multi_thread")]
    async fn oauth_requests_are_for_the_owner_and_need_the_section() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        let refused = daemon.handle_request(UID + 1, Request::Connections).await;
        assert!(matches!(refused, Response::Error { ref message } if message.contains("owner")));
        // With no [san_mateo], the listing is off and a connect fails.
        let none = daemon.handle_request(UID, Request::Connections).await;
        assert!(matches!(none, Response::Off { ref message } if message.contains("[san_mateo]")));
        let connect = Request::Connect {
            integration: String::from("acme"),
        };
        let failed = daemon.handle_request(UID, connect).await;
        assert!(
            matches!(failed, Response::Error { ref message } if message.contains("[san_mateo]"))
        );

        let fake = san_mateo::MemoryTransport::new();
        let config = crate::oauth::tests::section("acme", None);
        let connections = crate::oauth::tests::start(&db, &config, &fake)
            .await
            .unwrap();
        let mut daemon = daemon.with_connections(connections);
        let link = daemon
            .handle_request(
                UID,
                Request::Connect {
                    integration: String::from("acme"),
                },
            )
            .await;
        // The link holds a session token, so the assertion does not print it.
        assert!(
            matches!(&link, Response::ConnectLink { link } if link.contains("connect_session_token="))
        );
        let unknown = daemon
            .handle_request(
                UID,
                Request::Connect {
                    integration: String::from("x"),
                },
            )
            .await;
        assert!(matches!(unknown, Response::Error { .. }));
        // These answers come from San Mateo. The checks do not print them.
        let list = daemon.handle_request(UID, Request::Connections).await;
        assert!(matches!(list, Response::Connections { ref entries } if entries.is_empty()));
        let gone = daemon
            .handle_request(
                UID,
                Request::Disconnect {
                    integration: String::from("acme"),
                    connection: String::from("c-1"),
                },
            )
            .await;
        assert!(matches!(gone, Response::Disconnected { removed: false }));
        if let Some(connections) = daemon.connections.take() {
            connections.stop().await;
        }
    }

    /// A model for the memory tests. `remember <note>` calls the memory
    /// tool. `save <path> <text>` and `show <path>` call the file tools.
    /// `run <code>` calls `run_code`, and answers `ran: <stdout>`.
    /// `use <tool> <json>` calls any tool, and answers `got: <text>` for a
    /// text result.
    /// `recall` answers with the notes in its prompt, `quiet` gets
    /// `HEARTBEAT_OK`, and any other text gets `ok: <text>`. A
    /// consolidation pass gets one fact per episode that says `tea`.
    #[derive(Debug, Default)]
    struct MemoryModel {
        calls: std::sync::atomic::AtomicU64,
        passes: std::sync::atomic::AtomicU64,
        /// The system prompt of the last call that offered tools: the
        /// memory snapshot that the assistant saw.
        seen: std::sync::Mutex<String>,
        /// How many of the next chat calls fail as an overloaded provider.
        fails: std::sync::atomic::AtomicU64,
    }

    impl MemoryModel {
        /// Whether this call fails. Each call takes one failure.
        fn overloaded(&self) -> bool {
            use std::sync::atomic::Ordering;
            self.fails
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
        }

        fn text(message: &autumn_harvest_agent::ChatMessage) -> String {
            message
                .content
                .iter()
                .filter_map(|part| match part {
                    autumn_harvest_agent::ContentPart::Text(text) => {
                        Some(crate::clock::unstamped(text))
                    }
                    _ => None,
                })
                .collect()
        }

        /// The answer to a tool result: the text of a read, the output of
        /// a run, a plain text result, or the whole result of a run-log
        /// tool.
        fn echo(result: &serde_json::Value) -> Option<String> {
            let ran = result["stdout"]
                .as_str()
                .map(|out| format!("ran: {}", out.trim()));
            let said = result.as_str().map(|text| format!("got: {text}"));
            let logged = [
                "runs",
                "failures",
                "models",
                "idea",
                "goal",
                "wake",
                "skill_draft",
                "skills",
                "ticks",
                "build",
                "patch",
                "patches",
                "script",
                "script_draft",
                "scripts",
                "route",
                "job",
                "jobs",
                "task_skill",
                "recorded",
                "thread",
                "threads",
                "merged",
                // A sync of a project.
                "moved_to",
                // The meta tools of the catalog.
                "tools",
                "input_schema",
            ]
            .iter()
            .any(|key| result.get(key).is_some())
            .then(|| format!("log: {result}"));
            let failed = result["error"]
                .as_str()
                .map(|error| format!("error: {error}"));
            result["text"]
                .as_str()
                .map(str::to_owned)
                .or(ran)
                .or(said)
                .or(failed)
                .or(logged)
        }

        /// The text of a user turn past its heads. A tick prompt starts
        /// with its mark line, and a colleague's message with its frame.
        fn past_heads(user: String) -> String {
            if crate::wake::is_tick(&user) {
                user.split_once('\n').map_or_else(String::new, |(_, rest)| {
                    crate::clock::unstamped(rest).to_owned()
                })
            } else if littleguy_core::colleague::is_framed(&user) {
                user.split_once("]\n\n")
                    .map_or_else(String::new, |(_, rest)| rest.to_owned())
            } else {
                user
            }
        }

        fn reply(request: &autumn_harvest_agent::ChatRequest) -> autumn_harvest_agent::ContentPart {
            use autumn_harvest_agent::{ChatRole, ContentPart};
            let system = request
                .messages
                .first()
                .filter(|message| message.role == ChatRole::System)
                .map(Self::text)
                .unwrap_or_default();
            // A real model reads the plan block at the tail too. This
            // script answers the message before it.
            let last = littleguy_core::op_plan::before_tail(&request.messages).last();
            let user = last.map(Self::text).unwrap_or_default();
            let user = Self::past_heads(user);
            if system == autumn_harvest_agent::consolidate::PASS_SYSTEM {
                let facts: Vec<serde_json::Value> = user
                    .lines()
                    .filter(|line| line.contains("tea"))
                    // Engine 0.12 lists the facts of the block first, each
                    // with an id of its own. Only an episode is a source.
                    .filter_map(|line| line.split("<episode id=\"").nth(1)?.split('"').next())
                    .map(|id| {
                        serde_json::json!({
                            "subject": "mark", "relation": "likes", "object": "tea",
                            "episodes": [id],
                        })
                    })
                    .collect();
                return ContentPart::Text(serde_json::json!({ "facts": facts }).to_string());
            }
            let answered = last.is_some_and(|message| {
                message
                    .content
                    .iter()
                    .any(|part| matches!(part, ContentPart::ToolResult { .. }))
            });
            if answered {
                // A read answers with the text of the file.
                let read = last
                    .into_iter()
                    .flat_map(|message| &message.content)
                    .find_map(|part| match part {
                        ContentPart::ToolResult { content, .. } => {
                            serde_json::from_str::<serde_json::Value>(content).ok()
                        }
                        _ => None,
                    })
                    .and_then(|result| Self::echo(&result));
                return ContentPart::Text(read.unwrap_or_else(|| String::from("noted")));
            }
            let file_call = |name: &str, arguments: serde_json::Value| ContentPart::ToolCall {
                id: String::from("call-1"),
                name: String::from(name),
                arguments,
            };
            if let Some(rest) = user.strip_prefix("save ") {
                let (path, text) = rest.split_once(' ').unwrap_or((rest, ""));
                return file_call(
                    "write_file",
                    serde_json::json!({"path": path, "text": text}),
                );
            }
            if let Some(code) = user.strip_prefix("run ") {
                return file_call(
                    crate::sandbox::TOOL,
                    serde_json::json!({"runtime": "sh", "code": code}),
                );
            }
            if let Some(rest) = user.strip_prefix("use ") {
                let (tool, input) = rest.split_once(' ').unwrap_or((rest, "{}"));
                let input = serde_json::from_str(input).unwrap_or_default();
                return file_call(tool, input);
            }
            if let Some(path) = user.strip_prefix("show ") {
                return file_call("read_file", serde_json::json!({"path": path}));
            }
            if let Some(note) = user.strip_prefix("remember ") {
                return ContentPart::ToolCall {
                    id: String::from("call-1"),
                    name: String::from(autumn_harvest_agent::memory::MEMORY_TOOL),
                    arguments: serde_json::json!({
                        "action": "add", "block": "memory", "text": note,
                    }),
                };
            }
            if user == "quiet" {
                return ContentPart::Text(String::from(
                    autumn_harvest_agent::delivery::HEARTBEAT_OK,
                ));
            }
            if user != "recall" {
                return ContentPart::Text(format!("ok: {user}"));
            }
            // The house prompt has bullets of its own. Only the memory
            // block holds notes.
            let house: Vec<&str> = littleguy_core::config::DEFAULT_SYSTEM.lines().collect();
            let notes: Vec<&str> = system
                .lines()
                .filter(|line| !house.contains(line))
                .filter_map(|line| line.strip_prefix("- "))
                .collect();
            ContentPart::Text(format!("I know: {}", notes.join("; ")))
        }
    }

    impl AgentModel for MemoryModel {
        fn chat<'a>(
            &'a self,
            request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            use std::sync::atomic::Ordering;
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if !request.tools.is_empty() && self.overloaded() {
                    return Err(autumn_harvest_agent::AgentError::new(
                        autumn_harvest_agent::ErrorKind::Unavailable,
                        "overloaded",
                    ));
                }
                let content = Self::reply(request);
                if request.tools.is_empty() {
                    self.passes.fetch_add(1, Ordering::SeqCst);
                } else if let Some(system) = request.messages.first() {
                    *self
                        .seen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Self::text(system);
                }
                let stop_reason =
                    if matches!(content, autumn_harvest_agent::ContentPart::ToolCall { .. }) {
                        autumn_harvest_agent::StopReason::ToolUse
                    } else {
                        autumn_harvest_agent::StopReason::EndTurn
                    };
                Ok(autumn_harvest_agent::ChatResponse {
                    content: vec![content],
                    stop_reason,
                    usage: autumn_harvest_agent::TokenUsage::new(1, 1),
                })
            })
        }
    }

    #[test]
    fn an_early_stop_is_never_an_empty_reply() {
        use autumn_harvest_agent::AgentStop;
        let Response::Reply { text, .. } = answer_of(Some(AgentStop::Completed), " Hi. ") else {
            panic!("a completed op with text is a reply");
        };
        assert_eq!(text, "Hi.");
        assert!(matches!(
            answer_of(Some(AgentStop::Completed), ""),
            Response::NoAnswer { .. }
        ));
        let Response::NoAnswer { reason } = answer_of(Some(AgentStop::StepsExhausted), "") else {
            panic!("an early stop with no text is no answer");
        };
        assert!(reason.contains("tool round"));
        let Response::Reply { text, .. } = answer_of(Some(AgentStop::LoopDetected), "Half done.")
        else {
            panic!("an early stop keeps its text");
        };
        assert!(text.starts_with("Half done."));
        assert!(text.contains("I stopped early"));
    }

    /// The state after `segments` ops, the last one ended by `stop`. Its
    /// transcript has an older op, then one that wrote `texts`.
    fn stopped(
        stop: autumn_harvest_agent::AgentStop,
        segments: u64,
        texts: &[&str],
    ) -> autumn_harvest_agent::AgentState {
        use autumn_harvest_agent::{ChatMessage, ChatRole};
        let mut state = autumn_harvest_agent::AgentState::default();
        state.last_stop = Some(stop);
        state.segments = segments;
        state.transcript = vec![
            ChatMessage::text(ChatRole::User, "old"),
            ChatMessage::text(ChatRole::Assistant, "Old text."),
            ChatMessage::text(ChatRole::User, "go"),
        ];
        state.transcript.extend(
            texts
                .iter()
                .map(|text| ChatMessage::text(ChatRole::Assistant, *text)),
        );
        state
    }

    #[test]
    fn the_part_of_an_answer_is_the_last_text_of_a_bounded_op() {
        use autumn_harvest_agent::AgentStop;
        let after = stopped(AgentStop::StepsExhausted, 1, &["One.", "Two.", ""]);
        let Some(Response::Reply { text, .. }) = part_of_answer(None, &after) else {
            panic!("the op wrote text");
        };
        assert!(text.starts_with("Two."), "{text}");
        assert!(text.contains("I stopped early"), "{text}");
        // The note of an undo does not start an op (issue #657).
        let mut undone = after;
        undone.transcript.push(crate::engine_note::tests::note());
        assert!(matches!(
            part_of_answer(None, &undone),
            Some(Response::Reply { text, .. }) if text.starts_with("Two.")
        ));
        // An op with no text of its own never takes the text of the op
        // before it.
        let silent = stopped(AgentStop::StepsExhausted, 1, &[""]);
        assert_eq!(part_of_answer(None, &silent), None);
    }

    #[test]
    fn a_half_done_round_and_an_answer_leave_no_part() {
        use autumn_harvest_agent::AgentStop;
        for stop in [
            AgentStop::Completed,
            AgentStop::Interrupted,
            AgentStop::TranscriptFull,
        ] {
            assert_eq!(part_of_answer(None, &stopped(stop, 1, &["One."])), None);
        }
    }

    #[test]
    fn the_part_of_an_answer_needs_one_op_that_did_not_fail() {
        use autumn_harvest_agent::AgentStop;
        let before = stopped(AgentStop::Completed, 1, &[]);
        let mut after = stopped(AgentStop::StepsExhausted, 2, &["One."]);
        assert!(part_of_answer(Some(&before), &after).is_some());
        // The first op of a new database is op 1, so another op ran too.
        assert_eq!(part_of_answer(None, &after), None);
        // A failed op leaves the stop and the text of the op before it.
        after.failures = 1;
        assert_eq!(part_of_answer(Some(&before), &after), None);
        after.failures = 0;
        // No op ran, or a tick ran beside the op.
        for segments in [1, 3] {
            after.segments = segments;
            assert_eq!(part_of_answer(Some(&before), &after), None);
        }
    }

    /// A model that asks for another tool call each time, so an op runs out
    /// of tool rounds.
    #[derive(Debug, Default)]
    struct BusyModel {
        calls: std::sync::atomic::AtomicU64,
    }

    impl AgentModel for BusyModel {
        fn chat<'a>(
            &'a self,
            _request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            use std::sync::atomic::Ordering;
            Box::pin(async move {
                // Each call reads another path, so no two calls repeat.
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(autumn_harvest_agent::ChatResponse {
                    content: vec![autumn_harvest_agent::ContentPart::ToolCall {
                        id: format!("c{n}"),
                        name: String::from("read_file"),
                        arguments: serde_json::json!({"path": format!("notes/{n}.md")}),
                    }],
                    stop_reason: autumn_harvest_agent::StopReason::ToolUse,
                    usage: autumn_harvest_agent::TokenUsage::new(1, 1),
                })
            })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_that_runs_out_of_tool_rounds_says_so() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let busy = Arc::new(BusyModel::default());
        let mut config = config();
        config.max_steps = Some(3);
        let model: Arc<dyn AgentModel> = Arc::clone(&busy) as Arc<dyn AgentModel>;
        let mut daemon =
            Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false).unwrap();
        let Response::NoAnswer { reason } = daemon.handle_request(UID, request("b-1", "dig")).await
        else {
            panic!("an op that ran out of rounds answered");
        };
        assert!(reason.contains("tool round"));
        // The config caps the rounds: three ran, and the fourth call found
        // the cap.
        assert_eq!(busy.calls.load(Ordering::SeqCst), 4);
    }

    /// Opens a daemon on `db` with `max_steps` and a [`BusyModel`], sends
    /// one message, and returns the model calls of that message.
    async fn busy_calls(daemon: &mut Daemon, busy: &BusyModel, key: &str) -> u64 {
        use std::sync::atomic::Ordering;
        let before = busy.calls.load(Ordering::SeqCst);
        let response = daemon.handle_request(UID, request(key, "dig")).await;
        assert!(matches!(response, Response::NoAnswer { .. }));
        busy.calls.load(Ordering::SeqCst) - before
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_reload_reaches_the_next_message() {
        let dir = tempfile::tempdir().unwrap();
        let busy = Arc::new(BusyModel::default());
        let mut config = config();
        config.max_steps = Some(3);
        let model: Arc<dyn AgentModel> = Arc::clone(&busy) as Arc<dyn AgentModel>;
        let mut daemon =
            Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false).unwrap();
        assert_eq!(busy_calls(&mut daemon, &busy, "r-1").await, 4);
        config.max_steps = Some(5);
        daemon.reload(config).unwrap();
        // The run that read three rounds ended, so this message has five.
        assert_eq!(busy_calls(&mut daemon, &busy, "r-2").await, 6);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_reaches_the_next_message() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let busy = Arc::new(BusyModel::default());
        let model: Arc<dyn AgentModel> = Arc::clone(&busy) as Arc<dyn AgentModel>;
        let mut config = config();
        config.max_steps = Some(3);
        let mut daemon = Daemon::open(&db, &config, Arc::clone(&model), UID, false).unwrap();
        assert_eq!(busy_calls(&mut daemon, &busy, "s-1").await, 4);
        drop(daemon);
        config.max_steps = Some(5);
        let mut daemon = Daemon::open(&db, &config, model, UID, false).unwrap();
        assert_eq!(busy_calls(&mut daemon, &busy, "s-2").await, 6);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_ended_run_goes_after_keep_days_and_the_running_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(OfflineModel::new()),
            UID,
            false,
        )
        .unwrap();
        for key in ["k-1", "k-2"] {
            let response = daemon.handle_request(UID, request(key, "hello")).await;
            assert!(matches!(response, Response::Reply { .. }));
        }
        let now = Timestamp::now();
        // Each message ended its run. Within thirty days, every run stays.
        let early = daemon
            .purge(now + jiff::SignedDuration::from_hours(24 * 29))
            .unwrap();
        assert_eq!(early.map(|report| report.removed), Some(0));
        // The purge waits a day before it looks again.
        let soon = daemon.purge(
            now + jiff::SignedDuration::from_hours(24 * 29) + jiff::SignedDuration::from_hours(1),
        );
        assert!(soon.unwrap().is_none());
        let late = daemon
            .purge(now + jiff::SignedDuration::from_hours(24 * 31))
            .unwrap()
            .unwrap();
        assert!(late.removed >= 2, "the ended runs of both messages go");
        assert!(late.complete);
        // The run that waits for the next message stays, and it answers.
        assert!(
            sqlite::current_run(&daemon.rt, daemon.assistant())
                .unwrap()
                .is_some()
        );
        let response = daemon.handle_request(UID, request("k-3", "hello")).await;
        assert!(matches!(response, Response::Reply { .. }));
    }

    fn reply_text(response: &Response) -> &str {
        match response {
            Response::Reply { text, .. } => text,
            _ => "",
        }
    }

    /// The fact of the tea episodes, as the pass writes it. With the
    /// `fact-overwrite` feature, the subject and the relation end with `|`
    /// (ADR `a-newer-fact-replaces-the-older`).
    #[cfg(feature = "fact-overwrite")]
    const TEA: &str = "mark | likes | tea";
    /// The fact of the tea episodes, as the engine writes it.
    #[cfg(not(feature = "fact-overwrite"))]
    const TEA: &str = "mark likes tea";

    fn notes(db: &Path) -> Vec<String> {
        use autumn_harvest_agent::memory::{MemoryScope, MemoryStore};
        let stores = littleguy_stores::SqliteStores::open(crate::memory::path_for(db)).unwrap();
        let scope = MemoryScope::new("agent:assistant/mark");
        let blocks = futures_ready(stores.load(&scope)).unwrap();
        // Each entry takes its date (ADR `a-fact-ends-what-it-makes-false`).
        blocks
            .into_iter()
            .find(|block| block.label == "memory")
            .map(|block| {
                block
                    .entries
                    .iter()
                    .map(|entry| littleguy_core::conflict::without_date(entry))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Runs a store future, which is ready at once.
    fn futures_ready<T>(future: impl std::future::Future<Output = T>) -> T {
        use std::task::{Context, Poll, Waker};
        let mut future = std::pin::pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("a store call waited"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_note_reaches_the_next_run_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        {
            let mut daemon =
                Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
            let noted = daemon
                .handle_request(UID, request("m-1", "remember Mark drinks tea"))
                .await;
            assert_eq!(reply_text(&noted), "noted");
        }
        assert_eq!(notes(&db), vec![String::from("Mark drinks tea")]);

        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        let recall = daemon.handle_request(UID, request("m-2", "recall")).await;
        assert_eq!(
            littleguy_core::conflict::without_date(reply_text(&recall)),
            "I know: Mark drinks tea"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_nightly_pass_turns_episodes_into_facts_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MemoryModel::default());
        let mut daemon = Daemon::open(
            &db,
            &config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap();
        daemon
            .handle_request(UID, request("m-1", "I like tea"))
            .await;
        daemon
            .handle_request(UID, request("m-2", "the weather is bad"))
            .await;

        // Fire the nightly schedule now, as 03:00 would.
        let schedules = daemon.rt.list_schedules().unwrap();
        assert_eq!(schedules.len(), 1);
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        let passes = model.passes.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(passes, 1);
        let facts = notes(&db);
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert!(
            facts[0].starts_with(&format!("{TEA} [episodes: ")),
            "{facts:?}"
        );

        // No new episode waits, so the next firing calls no model.
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        assert_eq!(model.passes.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A model that answers each op with "ok". Its first pass says that
    /// Mark lives in Paris, and each later pass says Rome.
    #[cfg(feature = "fact-overwrite")]
    #[derive(Debug, Default)]
    struct MovingModel {
        passes: std::sync::Mutex<Vec<String>>,
    }

    #[cfg(feature = "fact-overwrite")]
    impl AgentModel for MovingModel {
        fn chat<'a>(
            &'a self,
            request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            use autumn_harvest_agent::{ChatResponse, ContentPart, StopReason, TokenUsage};
            Box::pin(async move {
                let pass = request.messages.first().is_some_and(|first| {
                    MemoryModel::text(first) == autumn_harvest_agent::consolidate::PASS_SYSTEM
                });
                let text = if pass {
                    let user = request
                        .messages
                        .last()
                        .map(MemoryModel::text)
                        .unwrap_or_default();
                    let count = {
                        let mut passes = self.passes.lock().unwrap();
                        passes.push(user.clone());
                        passes.len()
                    };
                    // The facts of the block come first, with ids of their
                    // own. The source is the episode.
                    let id = user
                        .split("<episode id=\"")
                        .nth(1)
                        .and_then(|rest| rest.split('"').next())
                        .unwrap_or_default()
                        .to_owned();
                    let place = if count > 1 { "Rome" } else { "Paris" };
                    serde_json::json!({"facts": [{
                        "subject": "Mark", "relation": "lives in", "object": place,
                        "episodes": [id],
                    }]})
                    .to_string()
                } else {
                    String::from("ok")
                };
                Ok(ChatResponse {
                    content: vec![ContentPart::Text(text)],
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::new(1, 1),
                })
            })
        }
    }

    /// A later pass replaces the fact that changed, and the record of ADR
    /// `memory-makes-room` keeps the older one.
    #[cfg(feature = "fact-overwrite")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_later_pass_replaces_a_fact_that_changed() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MovingModel::default());
        let mut daemon = Daemon::open(
            &db,
            &config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap();
        let pass = |daemon: &mut Daemon| {
            daemon
                .rt
                .trigger_schedule(
                    autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                    false,
                    None,
                )
                .unwrap();
        };
        daemon
            .handle_request(UID, request("m-1", "I live in Paris"))
            .await;
        pass(&mut daemon);
        daemon.rt.run_until_idle().await.unwrap();
        let first = notes(&db);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].starts_with("Mark | lives in | Paris [episodes: "));

        daemon
            .handle_request(UID, request("m-2", "I moved to Rome"))
            .await;
        pass(&mut daemon);
        daemon.rt.run_until_idle().await.unwrap();
        let second = notes(&db);
        assert_eq!(second.len(), 1, "one current fact: {second:?}");
        assert!(
            second[0].starts_with("Mark | lives in | Rome [episodes: "),
            "{second:?}"
        );

        // The second pass read the known fact and the rule.
        let passes = model.passes.lock().unwrap().clone();
        assert_eq!(passes.len(), 2);
        assert!(passes[0].contains("(none)"));
        // The known fact shows with its date (ADR
        // `a-fact-ends-what-it-makes-false`).
        assert!(passes[1].contains("<fact>Mark | lives in | Paris ("));
        assert!(passes[1].contains(crate::facts::RULE));

        #[cfg(feature = "memory-cleanup")]
        {
            let stores =
                littleguy_stores::SqliteStores::open(crate::memory::path_for(&db)).unwrap();
            let left = stores.memory_left(10).unwrap();
            assert_eq!(left.len(), 1, "{left:?}");
            let plain = |text: &str| littleguy_core::conflict::without_date(text);
            assert_eq!(plain(&left[0].entry), first[0]);
            assert_eq!(
                left[0].replaced_by.as_deref().map(plain),
                Some(second[0].clone())
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn memory_off_keeps_no_notes_and_no_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut on = config();
        drop(open_with(&db, &on));
        on.memory.enabled = false;
        // The goals and ideas live in the memory file too.
        on.tools.plans = false;
        let mut daemon = open_with(&db, &on);
        assert!(daemon.rt.list_schedules().unwrap().is_empty());
        let reply = daemon.handle_request(UID, request("m-1", "hi")).await;
        assert!(matches!(reply, Response::Reply { .. }));
        // A daemon that never kept memory opens no memory file.
        let fresh = dir.path().join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        drop(open_with(&fresh.join("lg.db"), &on));
        assert!(!crate::memory::path_for(&fresh.join("lg.db")).exists());
    }

    #[test]
    fn a_bad_consolidation_schedule_is_refused_at_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut bad = config();
        bad.memory.timezone = String::from("Mars/Olympus");
        let error = Daemon::open(
            &dir.path().join("lg.db"),
            &bad,
            Arc::new(OfflineModel::new()),
            UID,
            false,
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("memory.consolidate"),
            "{error:#}"
        );
    }

    fn brief_config(prompt: &str, to: Option<&str>) -> Config {
        let mut config = config();
        config.brief = Some(littleguy_core::BriefConfig {
            schedule: String::from("0 8 * * *"),
            timezone: String::from("UTC"),
            prompt: String::from(prompt),
            to: to.map(|sender| SenderId::new(sender).unwrap()),
        });
        config
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    fn heartbeat_config() -> Config {
        let mut config = config();
        config.heartbeat = Some(littleguy_core::HeartbeatConfig {
            every_minutes: 60,
            quiet: None,
            timezone: String::from("UTC"),
            research: true,
            deliver: littleguy_core::HeartbeatDelivery::Web,
            prompt: String::from("check in"),
        });
        config
    }

    #[test]
    fn only_a_timer_at_or_just_after_the_arm_takes_its_kind() {
        assert!(trails(1_000, 1_000));
        assert!(trails(1_000, 1_000 + KIND_SLACK_MS));
        // An earlier timer, such as the consolidation slot, is another
        // timer.
        assert!(!trails(1_000, 999));
        assert!(!trails(31_000, 1_000));
        assert!(!trails(1_000, 1_001 + KIND_SLACK_MS));
        assert!(!trails(i64::MIN, i64::MAX));
    }

    #[cfg(any(
        feature = "reflection",
        all(feature = "heartbeat", any(feature = "discord", feature = "sandbox"))
    ))]
    fn armed(daemon: &Daemon) -> Option<Timestamp> {
        daemon
            .wake
            .as_ref()
            .and_then(Wake::armed_at)
            .map(|(at, _)| at)
    }

    #[cfg(any(
        feature = "reflection",
        all(feature = "heartbeat", any(feature = "discord", feature = "sandbox"))
    ))]
    fn utc(text: &str) -> Timestamp {
        text.parse::<Timestamp>().unwrap()
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_heartbeat_wakes_the_model_only_with_work_and_speaks_in_the_chat() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &heartbeat_config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(utc("2026-11-14T13:00:00Z")));
        // A hook answer names the heartbeat as the next wake (ADR
        // `the-next-wake-names-its-kind`).
        assert_eq!(daemon.hook_status().next_wake_kind, Some("heartbeat"));

        // No goal is due and no idea waits: the tick costs no model call.
        clock.set("2026-11-14T13:00:01Z");
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), 0);
        assert_eq!(armed(&daemon), Some(utc("2026-11-14T14:00:01Z")));
        // The tick log says the precheck skipped it.
        #[cfg(feature = "self-debug")]
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        #[cfg(feature = "self-debug")]
        {
            let skipped = stores.recent_ticks(1).unwrap();
            assert_eq!(skipped[0].kind, "heartbeat");
            assert!(skipped[0].outcome.starts_with("skipped by the precheck"));
        }

        // An idea waits, so the next heartbeat runs, and it speaks.
        daemon
            .handle_request(
                UID,
                request(
                    "h-1",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T14:00:02Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        let Response::History { turns } = daemon.handle_request(UID, Request::History).await else {
            panic!("no history");
        };
        let last = turns.last().unwrap();
        assert_eq!(last.from, Speaker::Unprompted);
        assert_eq!(last.text, "ok: check in");
        // This time the heartbeat ran. The log row comes at the next arm.
        clock.set("2026-11-14T14:00:30Z");
        daemon.tick().await.unwrap();
        #[cfg(feature = "self-debug")]
        // It says what the tick did, and the person's add_idea is not part
        // of it.
        assert_eq!(
            stores.recent_ticks(1).unwrap()[0].outcome,
            "ran; no tool calls; answered: ok: check in"
        );
        // The message prints no turn, so a failure logs no conversation.
        assert!(
            !turns.iter().any(|turn| turn.text.contains("[littleguy")),
            "a tick prompt shows in the history"
        );
    }

    /// The unread count, from the loop and from the reads beside it. Both
    /// must agree.
    async fn unread_count(daemon: &mut Daemon) -> u64 {
        let looped = daemon.handle_request(UID, Request::Unread).await;
        // As the run loop does after each job.
        daemon.publish();
        let beside = daemon.reads().answer(UID, &Request::Unread).await;
        assert_eq!(beside.as_ref(), Some(&looped), "the reads disagree");
        let Response::Unread { count } = looped else {
            panic!("no unread count");
        };
        count
    }

    /// The chat thread: its turns, the kept news that left the window, and
    /// the newest row. The loop and the reads beside it must agree.
    async fn thread(daemon: &mut Daemon) -> (Vec<Turn>, Vec<crate::protocol::KeptNews>, u64) {
        let looped = daemon.handle_request(UID, Request::Thread).await;
        daemon.publish();
        let beside = daemon.reads().answer(UID, &Request::Thread).await;
        assert_eq!(beside.as_ref(), Some(&looped), "the reads disagree");
        let Response::Thread {
            turns,
            earlier,
            kept,
        } = looped
        else {
            panic!("no thread");
        };
        (turns, earlier, kept)
    }

    /// Marks the whole thread and the kept news as seen, as the chat page
    /// does.
    async fn see_all(daemon: &mut Daemon) {
        let (turns, _, shown) = thread(daemon).await;
        let mark = crate::unread::mark_of(&turns);
        assert_eq!(
            daemon
                .handle_request(UID, Request::MarkSeen { mark, shown })
                .await,
            Response::Seen
        );
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_heartbeat_with_news_raises_the_unread_count_and_a_mark_clears_it() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &heartbeat_config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        daemon
            .handle_request(
                UID,
                request(
                    "u-1",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;
        // The owner saw the thread. A person turn is no news.
        see_all(&mut daemon).await;
        assert_eq!(unread_count(&mut daemon).await, 0);

        // The heartbeat has news: the count goes up.
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T13:00:02Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        assert_eq!(unread_count(&mut daemon).await, 1);

        // The owner opens the chat: the count clears.
        see_all(&mut daemon).await;
        assert_eq!(unread_count(&mut daemon).await, 0);
    }

    /// A daemon with a window of 4 turns and one unread news turn in it.
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    async fn daemon_with_news(dir: &std::path::Path) -> Daemon {
        use std::sync::atomic::Ordering;
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let mut config = heartbeat_config();
        config.window = 4;
        let mut daemon = Daemon::open(
            &dir.join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        daemon
            .handle_request(
                UID,
                request(
                    "w-0",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;
        see_all(&mut daemon).await;
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T13:00:02Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        // The tick log row comes at the next arm. The loop keeps the news.
        clock.set("2026-11-14T13:00:30Z");
        daemon.tick().await.unwrap();
        assert_eq!(unread_count(&mut daemon).await, 1);
        daemon
    }

    /// News that leaves the window before the owner looks still counts. It
    /// waits in the kept news until the owner looks (issue 160).
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn news_that_leaves_the_window_waits_until_the_owner_looks() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Box::pin(daemon_with_news(dir.path())).await;

        // The owner talks on another channel. The news leaves the window.
        for n in 1..=3 {
            daemon
                .handle_request(UID, request(&format!("w-{n}"), &format!("note {n}")))
                .await;
        }
        let (turns, earlier, _) = thread(&mut daemon).await;
        assert!(
            turns.iter().all(|turn| turn.from != Speaker::Unprompted),
            "the news is still in the window"
        );
        assert_eq!(unread_count(&mut daemon).await, 1);
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].text, "ok: check in");

        // The owner looks: the count clears, and the row goes.
        see_all(&mut daemon).await;
        assert_eq!(unread_count(&mut daemon).await, 0);
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        assert_eq!(stores.kept_news().unwrap(), []);
    }

    /// A new conversation clears the window. The unread news stays.
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_conversation_keeps_the_unread_news() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Box::pin(daemon_with_news(dir.path())).await;
        daemon.handle_request(UID, Request::NewConversation).await;
        let (turns, earlier, _) = thread(&mut daemon).await;
        assert_eq!(turns, []);
        assert_eq!(unread_count(&mut daemon).await, 1);
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].text, "ok: check in");
        see_all(&mut daemon).await;
        assert_eq!(unread_count(&mut daemon).await, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_conversation_resets_the_seen_mark() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("c-1", "hello")).await;
        see_all(&mut daemon).await;
        assert_eq!(
            daemon.handle_request(UID, Request::NewConversation).await,
            Response::Cleared
        );
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        assert_eq!(
            stores.seen_mark().unwrap(),
            Some(crate::protocol::SeenMark::default())
        );
        // News, then the same greeting as the last seen turn. The copy
        // does not hide the news.
        let tick = format!("{}\nany news", crate::wake::HEARTBEAT_MARK);
        daemon.handle_request(UID, request("c-2", &tick)).await;
        daemon.handle_request(UID, request("c-3", "hello")).await;
        assert_eq!(unread_count(&mut daemon).await, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_seen_mark_is_the_owners_and_lives_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mark = crate::protocol::SeenMark {
            turns: 2,
            tail: vec![5],
        };
        {
            let mut daemon = open(&db, Arc::new(OfflineModel::new()));
            // No conversation yet: nothing is unread.
            assert_eq!(unread_count(&mut daemon).await, 0);
            // A turn of the owner and its answer are no news.
            daemon.handle_request(UID, request("s-1", "hello")).await;
            see_all(&mut daemon).await;
            assert_eq!(unread_count(&mut daemon).await, 0);
            for stranger in [
                Request::Unread,
                Request::Thread,
                Request::MarkSeen {
                    mark: mark.clone(),
                    shown: 0,
                },
            ] {
                assert!(matches!(
                    daemon.handle_request(UID + 1, stranger.clone()).await,
                    Response::Error { .. }
                ));
                assert_eq!(daemon.reads().answer(UID + 1, &stranger).await, None);
            }
            assert_eq!(
                daemon
                    .handle_request(
                        UID,
                        Request::MarkSeen {
                            mark: mark.clone(),
                            shown: 0,
                        }
                    )
                    .await,
                Response::Seen
            );
        }
        let daemon = open(&db, Arc::new(OfflineModel::new()));
        let stores = crate::memory::open(&db, None).unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(mark));
        drop(daemon);
    }

    /// A model whose consolidation replies do not parse, and that answers
    /// the assistant as [`MemoryModel`] does.
    #[derive(Debug, Default)]
    struct BadPassModel {
        inner: MemoryModel,
    }

    impl AgentModel for BadPassModel {
        fn chat<'a>(
            &'a self,
            request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            let pass = request.messages.first().is_some_and(|first| {
                MemoryModel::text(first) == autumn_harvest_agent::consolidate::PASS_SYSTEM
            });
            if !pass {
                return self.inner.chat(request);
            }
            Box::pin(async move {
                // Cut off, as at an output cap.
                Ok(autumn_harvest_agent::ChatResponse {
                    content: vec![autumn_harvest_agent::ContentPart::Text(String::from(
                        r#"{"facts": [{"subject": "mark", "relation": "lik"#,
                    ))],
                    stop_reason: autumn_harvest_agent::StopReason::MaxTokens,
                    usage: autumn_harvest_agent::TokenUsage::new(1, 1),
                })
            })
        }
    }

    #[cfg(all(feature = "reflection", feature = "self-debug"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pass_that_wrote_no_fact_wakes_no_reflection_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(BadPassModel::default()),
            UID,
            false,
        )
        .unwrap();
        daemon
            .handle_request(UID, request("r-1", "I like tea"))
            .await;
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        daemon.tick().await.unwrap();
        assert!(
            daemon
                .wake
                .as_ref()
                .is_none_or(|wake| wake.pending_reflection().is_none()),
            "no reflection on a pass that learned nothing"
        );
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let row = &stores.recent_ticks(1).unwrap()[0];
        assert_eq!(row.kind, "reflection");
        assert_eq!(
            row.outcome,
            "skipped: the consolidation pass sent no facts (output_capped) and ended without \
             a mark, so 1 episode waits for the next pass; no model call"
        );
    }

    /// The fixed pass cap of autumn-harvest-agent 0.10.
    const OLD_PASS_CAP: u32 = 2048;

    /// A model that reasons: a pass reply under a cap of
    /// [`OLD_PASS_CAP`] is cut off, as the reasoning fills it. With more room it answers as
    /// [`MemoryModel`] does.
    #[derive(Debug, Default)]
    struct ReasoningModel {
        inner: MemoryModel,
        cut: BadPassModel,
    }

    impl AgentModel for ReasoningModel {
        fn chat<'a>(
            &'a self,
            request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            let cramped = request.max_tokens.is_some_and(|cap| cap <= OLD_PASS_CAP);
            if cramped {
                self.cut.chat(request)
            } else {
                self.inner.chat(request)
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pass_gets_room_for_a_model_that_reasons() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = Daemon::open(
            &db,
            &config(),
            Arc::new(ReasoningModel::default()),
            UID,
            false,
        )
        .unwrap();
        daemon
            .handle_request(UID, request("r-1", "I like tea"))
            .await;
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        let facts = notes(&db);
        assert_eq!(facts.len(), 1, "the pass wrote its fact: {facts:?}");
    }

    /// Fire the nightly schedule now, as 03:00 would, and read the pass
    /// that it ran.
    #[cfg(feature = "reflection")]
    async fn run_one_pass(daemon: &mut Daemon) -> crate::reflection::Pass {
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        let filter = autumn_harvest_sqlite::ExecutionFilter {
            workflow_name: Some(String::from(
                autumn_harvest_agent::consolidate::CONSOLIDATE_WORKFLOW_NAME,
            )),
            ..autumn_harvest_sqlite::ExecutionFilter::default()
        };
        let listed = daemon.rt.list_executions(&filter).unwrap().executions;
        let autumn_harvest_sqlite::Stored::Value(id) = &listed[0].exec_id else {
            panic!("no pass id");
        };
        crate::reflection::read_pass(&daemon.rt, id).unwrap()
    }

    #[cfg(feature = "reflection")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_pass_names_its_instance_and_the_episodes_that_it_marked() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap();
        daemon
            .handle_request(UID, request("r-1", "I like tea"))
            .await;
        let before = Timestamp::now();
        let pass = run_one_pass(&mut daemon).await;
        assert_eq!(pass.stop, "completed");
        assert!(pass.marked);
        assert_eq!(pass.episodes, 1);
        assert_eq!(pass.episode_ids.len(), 1, "{pass:?}");
        // The fact cites the episode that the pass read.
        assert!(pass.facts[0].contains(&pass.episode_ids[0]), "{pass:?}");
        assert_ne!(pass.exec, "");
        let started = pass.started.expect("a start time");
        assert!(started >= before - jiff::SignedDuration::from_secs(1));
        let text = crate::reflection::prompt(std::slice::from_ref(&pass)).unwrap();
        assert!(text.contains(&format!("- pass {}, started ", pass.exec)));
        assert!(text.contains(&format!("({}) and marked them", pass.episode_ids[0])));
        // The next op reads the block again, so it already holds the fact.
        let recall = daemon.handle_request(UID, request("r-2", "recall")).await;
        // The assertion prints no reply, so a failure logs no conversation.
        let said = littleguy_core::conflict::without_date(reply_text(&recall));
        assert!(said.contains(&pass.facts[0]));
    }

    #[cfg(feature = "reflection")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pass_that_ended_without_a_mark_reads_the_same_episodes_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(BadPassModel::default()),
            UID,
            false,
        )
        .unwrap();
        daemon
            .handle_request(UID, request("r-1", "I like tea"))
            .await;
        let first = run_one_pass(&mut daemon).await;
        assert_eq!(first.stop, "output_capped");
        assert!(!first.marked);
        assert_eq!(first.facts, Vec::<String>::new());
        assert_eq!(first.episode_ids.len(), 1, "{first:?}");
        // The episode stays pending, so a second pass reads the same id.
        let second = run_one_pass(&mut daemon).await;
        assert_ne!(second.exec, first.exec, "another pass instance");
        assert_eq!(second.episode_ids, first.episode_ids);
    }

    #[cfg(all(feature = "reflection", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_consolidation_pass_wakes_one_reflection_then_the_timer_stops() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T03:00:00Z");
        let hand = clock.clone();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon
            .handle_request(UID, request("r-1", "I like tea"))
            .await;
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        assert_eq!(model.passes.load(Ordering::SeqCst), 1);

        // The tick sees the pass and plans the reflection at the engine minimum.
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(utc("2026-11-14T03:01:00Z")));
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T03:01:01Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        let Response::History { turns } = daemon.handle_request(UID, Request::History).await else {
            panic!("no history");
        };
        let last = turns.last().unwrap();
        assert_eq!(last.from, Speaker::Unprompted);
        // The assertion prints no turn, so a failure logs no conversation.
        assert!(
            last.text
                .starts_with("ok: Your memory was just consolidated")
        );
        // It says what the pass sent, not only that it ran, and never
        // that the block changed.
        assert!(last.text.contains("read 1 episode ("));
        assert!(last.text.contains("and sent 1 fact to your memory store:"));
        assert!(!last.text.contains("added"));
        assert!(last.text.contains(TEA));
        // The memory block of the reflection op holds the fact already: the
        // op reads its snapshot when it starts, after the pass ended.
        let seen = model.seen.lock().unwrap().clone();
        assert!(seen.contains(TEA), "the snapshot holds the fact");

        // The pass counts once, and nothing else is planned: the timer stops.
        let after = model.calls.load(Ordering::SeqCst);
        for minute in 3..6 {
            clock.set(&format!("2026-11-14T03:0{minute}:30Z"));
            daemon.tick().await.unwrap();
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), after);
        // The eval task looks for real cases now, while the Sprite is awake.
        #[cfg(all(
            feature = "session-cases",
            any(feature = "followups", feature = "self-debug")
        ))]
        assert_eq!(
            daemon
                .kit
                .stores()
                .unwrap()
                .skill_evals_meta(crate::session_cases::DUE_KEY)
                .unwrap()
                .as_deref(),
            Some("due")
        );
        let booked = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .and_then(|state| state.next_heartbeat_ms);
        assert_eq!(booked, None);
    }

    /// The heartbeat setting that the engine holds for the assistant, and
    /// its next tick.
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    fn held(
        state: autumn_harvest_agent::AgentState,
    ) -> (Option<autumn_harvest_agent::AgentHeartbeat>, Option<i64>) {
        let beat = match state.heartbeat {
            autumn_harvest_agent::HeartbeatSetting::Custom { heartbeat } => Some(heartbeat),
            _ => None,
        };
        (beat, state.next_heartbeat_ms)
    }

    /// The nightly pass ends in quiet hours. The heartbeat is armed at the
    /// end of the window, and the reflection arms on top of it. When the
    /// reflection ends, the next arm aims at the same heartbeat. Its first
    /// key once dropped it, so the reflection fired every minute until the
    /// window ended.
    #[cfg(all(
        feature = "heartbeat",
        feature = "reflection",
        any(feature = "discord", feature = "sandbox")
    ))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reflection_in_quiet_hours_gives_the_timer_back_to_the_heartbeat() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        // 02:30 in Chicago. The window is 22:00 to 08:00 there.
        let clock = HandClock::at("2026-11-21T08:30:00Z");
        let hand = clock.clone();
        let mut config = heartbeat_config();
        if let Some(beat) = config.heartbeat.as_mut() {
            beat.quiet = Some(littleguy_core::QuietHours {
                start: 22 * 60,
                end: 8 * 60,
            });
            beat.timezone = String::from("America/Chicago");
        }
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon
            .handle_request(UID, request("q-1", "I like tea"))
            .await;
        daemon.tick().await.unwrap();
        // 08:00 in Chicago.
        let morning = utc("2026-11-21T14:00:00Z");
        assert_eq!(armed(&daemon), Some(morning));

        // 03:00 in Chicago: the nightly pass ends, and a reflection follows.
        clock.set("2026-11-21T09:00:00Z");
        daemon
            .rt
            .trigger_schedule(
                autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
                false,
                None,
            )
            .unwrap();
        daemon.rt.run_until_idle().await.unwrap();
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(utc("2026-11-21T09:01:00Z")));
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-21T09:01:01Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        assert_eq!(model.calls.load(Ordering::SeqCst), before + 1);

        // The next arm aims at the same heartbeat, and the engine takes it.
        clock.set("2026-11-21T09:01:30Z");
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(morning));
        let (beat, next) = held(
            sqlite::state(&daemon.rt, daemon.assistant())
                .await
                .unwrap()
                .unwrap(),
        );
        let beat = beat.expect("a custom heartbeat");
        assert!(
            beat.prompt.starts_with(crate::wake::HEARTBEAT_MARK),
            "the engine still holds: {}",
            beat.prompt.lines().next().unwrap_or_default()
        );
        assert!(beat.precheck);
        assert_eq!(next, Some(morning.as_millisecond()));

        // No reflection runs again before the morning.
        let after = model.calls.load(Ordering::SeqCst);
        for minute in [3, 10, 30] {
            clock.set(&format!("2026-11-21T09:{minute:02}:30Z"));
            daemon.tick().await.unwrap();
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), after);
    }

    /// Two arms aimed at one wake with different prompts both reach the
    /// engine. A reload that changes only the prompt arms the same time
    /// again.
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_prompt_at_the_same_wake_reaches_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let config = heartbeat_config();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        let first = daemon.arm_wake().await.unwrap().unwrap();
        daemon.tick().await.unwrap();
        let (beat, _) = held(
            sqlite::state(&daemon.rt, daemon.assistant())
                .await
                .unwrap()
                .unwrap(),
        );
        assert!(beat.unwrap().prompt.ends_with("check in"));

        let mut next = config.clone();
        if let Some(beat) = next.heartbeat.as_mut() {
            beat.prompt = String::from("look around");
        }
        daemon.reload(next).unwrap();
        let second = daemon.arm_wake().await.unwrap().unwrap();
        assert_ne!(first, second, "one wake, two settings, two keys");
        daemon.tick().await.unwrap();
        let (beat, next) = held(
            sqlite::state(&daemon.rt, daemon.assistant())
                .await
                .unwrap()
                .unwrap(),
        );
        assert!(beat.unwrap().prompt.ends_with("look around"));
        assert_eq!(next, Some(utc("2026-11-14T13:00:00Z").as_millisecond()));
    }

    /// Regression for #131: after a restart, the chain of wakes counts
    /// from the last message of the owner, not from the first wake.
    #[cfg(feature = "followups")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_keeps_the_chain_of_wakes() {
        use littleguy_stores::wakes::MAX_CHAIN;
        const MINUTE: i64 = 60_000;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let now = Timestamp::now().as_millisecond();
        let book =
            |stores: &SqliteStores, key: String| stores.add_wake(&key, now + 5 * MINUTE, "x", now);
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        let stores = daemon.kit.stores().unwrap();
        // Book a full chain of old wakes before the owner writes.
        for n in 0..MAX_CHAIN {
            book(&stores, format!("old{n}")).unwrap();
        }
        stores.finish_wakes(now + 5 * MINUTE).unwrap();
        daemon.handle_request(UID, request("m-1", "hello")).await;
        assert_eq!(stores.person_mark().unwrap(), Some(MAX_CHAIN));
        let half = MAX_CHAIN / 2;
        for n in 0..half {
            book(&stores, format!("before{n}")).unwrap();
        }
        drop((daemon, stores));
        let mut daemon = open(&db, Arc::new(OfflineModel::new()));
        let stores = daemon.kit.stores().unwrap();
        // The wakes before the restart still count, and the old ones do not.
        for n in half..MAX_CHAIN {
            book(&stores, format!("after{n}")).unwrap();
        }
        let error = book(&stores, String::from("over")).unwrap_err();
        assert!(
            error.message().contains("since the owner last wrote"),
            "{error}"
        );
    }

    #[cfg(any(feature = "discord", feature = "sandbox"))]
    #[cfg(feature = "followups")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_booked_wake_runs_once_at_its_time_then_the_timer_stops() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        // The tool reads the wall clock, so the daemon clock starts there.
        let start = Timestamp::now();
        let clock = HandClock::at(&crate::stamp::rfc3339(start));
        let hand = clock.clone();
        // No nightly pass: on the wall clock, one can fall in this test.
        let mut quiet = config();
        quiet.memory.enabled = false;
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &quiet,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        let booked = daemon
            .handle_request(
                UID,
                request(
                    "w-1",
                    r#"use wake {"action": "book", "in_minutes": 10, "about": "check the deploy"}"#,
                ),
            )
            .await;
        assert!(reply_text(&booked).starts_with(r#"log: {"at":"#));
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let pending = stores.pending_wakes().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].about, "check the deploy");

        // The next tick aims the timer at the wake.
        daemon.tick().await.unwrap();
        let (at, kind) = daemon.wake.as_ref().and_then(Wake::armed_at).unwrap();
        assert_eq!(kind, crate::wake::Kind::Followup);
        assert_eq!(at.as_millisecond(), pending[0].at_ms);
        // A hook answer names the kind of the next wake, so zerg can show
        // it (ADR `the-next-wake-names-its-kind`).
        let status = daemon.hook_status();
        let next = status.next_wake_ms.unwrap();
        assert!(trails(at.as_millisecond(), next));
        assert_eq!(status.next_wake_kind, Some("follow-up"));

        let before = model.calls.load(Ordering::SeqCst);
        clock.set(&crate::stamp::rfc3339(
            at + jiff::SignedDuration::from_secs(1),
        ));
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        let Response::History { turns } = daemon.handle_request(UID, Request::History).await else {
            panic!("no history");
        };
        let last = turns.last().unwrap();
        assert_eq!(last.from, Speaker::Unprompted);
        // The prompt is fixed. The text of the wake is not in it.
        assert!(last.text.starts_with("ok: A wake that you booked"));
        assert!(!last.text.contains("check the deploy"));

        // The wake is done, it runs once, and the timer stops.
        let after = model.calls.load(Ordering::SeqCst);
        for seconds in [30, 90, 150] {
            clock.set(&crate::stamp::rfc3339(
                at + jiff::SignedDuration::from_secs(seconds),
            ));
            daemon.tick().await.unwrap();
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), after);
        assert_eq!(stores.pending_wakes().unwrap(), []);
        let booked = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .and_then(|state| state.next_heartbeat_ms);
        assert_eq!(booked, None);
    }

    #[cfg(any(feature = "discord", feature = "sandbox"))]
    #[cfg(feature = "followups")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_booked_wake_survives_a_restart_and_fires_on_time() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MemoryModel::default());
        // The tool reads the wall clock, so the daemon clock starts there.
        let clock = HandClock::at(&crate::stamp::rfc3339(Timestamp::now()));
        // No nightly pass: on the wall clock, one can fall in this test.
        let mut quiet = config();
        quiet.memory.enabled = false;
        let open = |clock: &HandClock| {
            let hand = clock.clone();
            Daemon::open(
                &db,
                &quiet,
                Arc::clone(&model) as Arc<dyn AgentModel>,
                UID,
                false,
            )
            .unwrap()
            .with_clock(move || hand.now())
        };

        // Book a wake, then stop the daemon before it is due.
        {
            let mut daemon = open(&clock);
            daemon
                .handle_request(
                    UID,
                    request(
                        "r-1",
                        r#"use wake {"action": "book", "in_minutes": 30, "about": "check CI"}"#,
                    ),
                )
                .await;
            daemon.tick().await.unwrap();
        }

        // The next start arms the wake at the time it was booked for.
        let mut daemon = open(&clock);
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let booked = stores.pending_wakes().unwrap();
        assert_eq!(
            booked.len(),
            1,
            "the wake is still pending after the restart"
        );
        daemon.tick().await.unwrap();
        let (at, kind) = daemon.wake.as_ref().and_then(Wake::armed_at).unwrap();
        assert_eq!(kind, crate::wake::Kind::Followup);
        assert_eq!(at.as_millisecond(), booked[0].at_ms);

        // At its time, it fires once.
        let before = model.calls.load(Ordering::SeqCst);
        clock.set(&crate::stamp::rfc3339(
            at + jiff::SignedDuration::from_secs(1),
        ));
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        for seconds in [30, 90] {
            clock.set(&crate::stamp::rfc3339(
                at + jiff::SignedDuration::from_secs(seconds),
            ));
            daemon.tick().await.unwrap();
        }
        assert_eq!(stores.pending_wakes().unwrap(), []);

        // The tick log has it, and so does the wakes view of run_log.
        #[cfg(feature = "self-debug")]
        {
            let ticks = stores.recent_ticks(5).unwrap();
            assert_eq!(ticks[0].kind, "follow-up");
            assert_eq!(ticks[0].due_ms, booked[0].at_ms);
            let outcome = &ticks[0].outcome;
            assert!(outcome.starts_with("ran; "), "the tick ran");
            assert!(
                outcome.ends_with("; ended 1 booked wake"),
                "it ended the booked wake"
            );
            let seen = daemon
                .handle_request(UID, request("r-2", r#"use run_log {"view": "wakes"}"#))
                .await;
            assert!(reply_text(&seen).contains(r#""kind":"follow-up""#));
        }
    }

    /// Issue #585: a wake that comes due while the daemon is down runs once
    /// at the next start, and the tick log has its row.
    #[cfg(any(feature = "discord", feature = "sandbox"))]
    #[cfg(feature = "followups")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_booked_wake_that_came_due_while_the_daemon_was_down_runs_once() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MemoryModel::default());
        // The tool reads the wall clock, so the daemon clock starts there.
        let clock = HandClock::at(&crate::stamp::rfc3339(Timestamp::now()));
        // No nightly pass: on the wall clock, one can fall in this test.
        let mut quiet = config();
        quiet.memory.enabled = false;
        let open = |clock: &HandClock| {
            let hand = clock.clone();
            Daemon::open(
                &db,
                &quiet,
                Arc::clone(&model) as Arc<dyn AgentModel>,
                UID,
                false,
            )
            .unwrap()
            .with_clock(move || hand.now())
        };
        {
            let mut daemon = open(&clock);
            let book = r#"use wake {"action": "book", "in_minutes": 1, "about": "look once"}"#;
            daemon.handle_request(UID, request("o-1", book)).await;
            daemon.tick().await.unwrap();
        }

        // The wake passes while no daemon runs, by more than the grace time.
        let start = clock.now() + jiff::SignedDuration::from_hours(8);
        clock.set(&crate::stamp::rfc3339(start));
        let before = model.calls.load(Ordering::SeqCst);
        let mut daemon = open(&clock);
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let booked = stores.pending_wakes().unwrap();
        assert_eq!(booked.len(), 1);
        for seconds in [0, 1, 30, 61, 62, 130, 200] {
            clock.set(&crate::stamp::rfc3339(
                start + jiff::SignedDuration::from_secs(seconds),
            ));
            daemon.tick().await.unwrap();
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), before + 1);
        assert_eq!(stores.pending_wakes().unwrap(), []);

        #[cfg(feature = "self-debug")]
        {
            let ticks = stores.recent_ticks(5).unwrap();
            assert_eq!(ticks.len(), 1);
            assert_eq!(ticks[0].kind, "follow-up");
            assert!(trails(booked[0].at_ms, ticks[0].due_ms));
            assert!(ticks[0].outcome.ends_with("; ended 1 booked wake"));
        }
    }

    /// The owner turns `[tools] plans` off while the daemon is down. The
    /// overdue tick then cannot read the booked wake, so the wake stays
    /// until plans are on again.
    #[cfg(any(feature = "discord", feature = "sandbox"))]
    #[cfg(feature = "followups")]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_overdue_wake_stays_when_plans_went_off_while_the_daemon_was_down() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at(&crate::stamp::rfc3339(Timestamp::now()));
        let open = |config: &Config| {
            let hand = clock.clone();
            let model = Arc::clone(&model) as Arc<dyn AgentModel>;
            Daemon::open(&db, config, model, UID, false)
                .unwrap()
                .with_clock(move || hand.now())
        };
        // The memory keeps the stores open with plans off.
        let mut config = config();
        {
            let mut daemon = open(&config);
            let book = r#"use wake {"action": "book", "in_minutes": 1, "about": "look once"}"#;
            daemon.handle_request(UID, request("p-1", book)).await;
            daemon.tick().await.unwrap();
        }
        config.tools.plans = false;
        let start = clock.now() + jiff::SignedDuration::from_mins(5);
        clock.set(&crate::stamp::rfc3339(start));
        let before = model.calls.load(Ordering::SeqCst);
        let mut daemon = open(&config);
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        assert!(model.calls.load(Ordering::SeqCst) > before, "the tick ran");
        let stores = daemon.kit.stores().unwrap();
        assert_eq!(stores.pending_wakes().unwrap().len(), 1);
    }

    /// Issue #585: the tick log has a brief and a heartbeat that came due
    /// while the daemon was down.
    #[cfg(all(
        feature = "heartbeat",
        feature = "self-debug",
        any(feature = "discord", feature = "sandbox")
    ))]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tick_log_has_a_wake_that_came_due_while_the_daemon_was_down() {
        for (config, label) in [
            (brief_config("Morning.", None), "brief"),
            (heartbeat_config(), "heartbeat"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("lg.db");
            let clock = HandClock::at("2026-11-09T07:00:00Z");
            let open = || {
                let hand = clock.clone();
                let model = Arc::new(MemoryModel::default()) as Arc<dyn AgentModel>;
                Daemon::open(&db, &config, model, UID, false)
                    .unwrap()
                    .with_clock(move || hand.now())
            };
            open().tick().await.unwrap();
            clock.set("2026-11-09T08:05:00Z");
            let mut daemon = open();
            for _ in 0..3 {
                daemon.tick().await.unwrap();
            }
            let stores = daemon.kit.stores().unwrap();
            let ticks = stores.recent_ticks(5).unwrap();
            assert_eq!(ticks.len(), 1, "{label}: {ticks:?}");
            assert_eq!(ticks[0].kind, label);
            let due = utc("2026-11-09T08:00:00Z").as_millisecond();
            assert!(trails(due, ticks[0].due_ms), "{label}: {ticks:?}");
        }
    }

    /// A model that moves the hand clock once, during the next call it
    /// gets, so a timer comes due in the middle of an op.
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[derive(Debug)]
    struct LateClockModel {
        inner: MemoryModel,
        clock: HandClock,
        jump: std::sync::Mutex<Option<&'static str>>,
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    impl std::fmt::Debug for HandClock {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("HandClock")
        }
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    impl AgentModel for LateClockModel {
        fn chat<'a>(
            &'a self,
            request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            let jump = self.jump.lock().unwrap().take();
            if let Some(at) = jump {
                self.clock.set(at);
            }
            self.inner.chat(request)
        }
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tick_in_the_same_drive_never_answers_for_a_person() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let model = Arc::new(LateClockModel {
            inner: MemoryModel::default(),
            clock: clock.clone(),
            jump: std::sync::Mutex::new(None),
        });
        let hand = clock.clone();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &heartbeat_config(),
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(utc("2026-11-14T13:00:00Z")));
        // An idea waits, so the heartbeat runs a model call.
        daemon
            .handle_request(
                UID,
                request(
                    "t-1",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;

        // The heartbeat comes due while the model answers the person.
        clock.set("2026-11-14T12:59:50Z");
        *model.jump.lock().unwrap() = Some("2026-11-14T13:00:05Z");
        let before = model.inner.calls.load(Ordering::SeqCst);
        let answer = daemon.handle_request(UID, request("t-2", "hi")).await;
        assert_eq!(
            reply_text(&answer),
            "ok: hi",
            "the person gets their own answer"
        );

        // The tick ran, in that drive or the next, and it speaks on its own.
        tick_until(&mut daemon, || {
            model.inner.calls.load(Ordering::SeqCst) >= before + 2
        })
        .await;
        let Response::History { turns } = daemon.handle_request(UID, Request::History).await else {
            panic!("no history");
        };
        let last = turns.last().unwrap();
        assert_eq!(last.from, Speaker::Unprompted);
        assert_eq!(last.text, "ok: check in");
        let hi = turns.iter().position(|turn| turn.text == "ok: hi").unwrap();
        assert_eq!(turns[hi].from, Speaker::Assistant);
    }

    #[cfg(all(
        feature = "heartbeat",
        feature = "notes",
        any(feature = "discord", feature = "sandbox")
    ))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_note_written_on_a_tick_is_kept() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let mut config = heartbeat_config();
        if let Some(beat) = config.heartbeat.as_mut() {
            beat.prompt = String::from(
                r#"use note {"action": "write", "name": "heartbeat-design", "text": "Fixed on a tick."}"#,
            );
        }
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        daemon
            .handle_request(
                UID,
                request(
                    "p-1",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T13:00:01Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let note = stores.note("heartbeat-design").unwrap().unwrap();
        assert_eq!(note.text, "Fixed on a tick.");
    }

    #[cfg(all(
        feature = "heartbeat",
        feature = "self-debug",
        any(feature = "discord", feature = "sandbox")
    ))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tick_that_writes_a_file_is_refused_and_does_not_hear_success() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let mut config = heartbeat_config();
        if let Some(beat) = config.heartbeat.as_mut() {
            beat.prompt = String::from("save notes/probe.md written on a tick");
        }
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        daemon
            .handle_request(
                UID,
                request(
                    "p-1",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T13:00:01Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        clock.set("2026-11-14T13:00:30Z");
        daemon.tick().await.unwrap();
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
        // The model hears that the write did not happen, not a byte count.
        // The policy refuses before the tool runs, so the row names the
        // refused call and not a call that ran (issue #535).
        assert!(
            outcome.starts_with("ran; was refused write_file; answered: "),
            "{outcome}"
        );
        assert!(
            outcome.contains("workspace") && outcome.contains("[permissions] unattended"),
            "{outcome}"
        );
        assert!(!outcome.contains("noted"), "{outcome}");
        let Response::Workspace { files } = daemon.handle_request(UID, Request::Workspace).await
        else {
            panic!("no workspace");
        };
        assert!(files.iter().all(|file| file.path != "notes/probe.md"));
    }

    #[cfg(all(
        feature = "heartbeat",
        feature = "self-debug",
        any(feature = "discord", feature = "sandbox")
    ))]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tick_log_names_the_tools_of_the_tick_and_not_of_the_person() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let mut config = heartbeat_config();
        if let Some(beat) = config.heartbeat.as_mut() {
            beat.prompt = String::from("use list_plans {}");
        }
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        // The person files an idea, so the heartbeat has work.
        daemon
            .handle_request(
                UID,
                request(
                    "p-1",
                    r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
                ),
            )
            .await;
        let before = model.calls.load(Ordering::SeqCst);
        clock.set("2026-11-14T13:00:01Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        clock.set("2026-11-14T13:00:30Z");
        daemon.tick().await.unwrap();
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
        assert!(
            outcome.starts_with("ran; called list_plans; answered: log: "),
            "{outcome}"
        );
        assert!(
            !outcome.contains(", plan") && !outcome.contains("called plan"),
            "the person's call is not the tick's"
        );
    }

    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_heartbeat_that_goes_away_stops_the_engine_timer() {
        let dir = tempfile::tempdir().unwrap();
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let config = heartbeat_config();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon.tick().await.unwrap();
        let booked = || async {
            sqlite::state(&daemon.rt, daemon.assistant())
                .await
                .unwrap()
                .and_then(|state| state.next_heartbeat_ms)
        };
        assert!(booked().await.is_some());

        let mut without = config;
        without.heartbeat = None;
        let merge = daemon.reload(without).unwrap();
        assert_eq!(merge.applied, ["heartbeat"]);
        daemon.tick().await.unwrap();
        let booked = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .and_then(|state| state.next_heartbeat_ms);
        assert_eq!(booked, None, "no plan, no tick");
    }

    #[test]
    fn the_next_tick_is_the_earlier_of_two_times() {
        assert_eq!(earlier(Some(5), Some(3)), Some(3));
        assert_eq!(earlier(Some(3), Some(5)), Some(3));
        assert_eq!(earlier(None, Some(5)), Some(5));
        assert_eq!(earlier(Some(5), None), Some(5));
        assert_eq!(earlier(None, None), None);
    }

    #[cfg(any(feature = "discord", feature = "sandbox", feature = "reflection"))]
    /// Ticks until `done` holds, at most twenty times.
    async fn tick_until(daemon: &mut Daemon, done: impl Fn() -> bool) {
        for _ in 0..20 {
            daemon.tick().await.unwrap();
            if done() {
                return;
            }
        }
    }

    /// A clock that a test moves by hand.
    #[cfg(any(feature = "discord", feature = "sandbox", feature = "reflection"))]
    #[derive(Clone)]
    struct HandClock(Arc<std::sync::atomic::AtomicI64>);

    #[cfg(any(feature = "discord", feature = "sandbox", feature = "reflection"))]
    impl HandClock {
        fn at(text: &str) -> Self {
            let clock = Self(Arc::new(std::sync::atomic::AtomicI64::new(0)));
            clock.set(text);
            clock
        }

        fn set(&self, text: &str) {
            let millis = text.parse::<Timestamp>().unwrap().as_millisecond();
            self.0.store(millis, std::sync::atomic::Ordering::SeqCst);
        }

        fn now(&self) -> Timestamp {
            let millis = self.0.load(std::sync::atomic::Ordering::SeqCst);
            crate::stamp::from_millis(millis).unwrap()
        }
    }

    #[cfg(feature = "discord")]
    /// A daemon with a brief, a hand clock and a fake Discord.
    fn brief_daemon(
        db: &Path,
        config: &Config,
        model: &Arc<MemoryModel>,
        clock: &HandClock,
        fake: &littleguy_channels::testing::FakeDiscord,
    ) -> Daemon {
        let hand = clock.clone();
        let daemon = Daemon::open(
            db,
            config,
            Arc::clone(model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_clock(move || hand.now());
        daemon
            .chats
            .set_discord(DiscordRest::new(fake.api_base.clone(), "token"));
        daemon
    }

    #[cfg(feature = "discord")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_brief_reaches_the_owner_once_a_day() {
        use littleguy_channels::testing::FakeDiscord;
        use std::sync::atomic::Ordering;

        let fake = FakeDiscord::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-09T07:00:00Z");
        let config = brief_config("Morning.", Some("discord:555"));
        let mut daemon = brief_daemon(&dir.path().join("lg.db"), &config, &model, &clock, &fake);

        let armed = daemon.arm_wake().await.unwrap();
        let armed = armed.unwrap();
        assert!(
            armed.starts_with("brief:2026-11-09T08:00:00+00:00#"),
            "{armed}"
        );
        // Before the slot, ticks send nothing and arm nothing new.
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        assert_eq!(daemon.arm_wake().await.unwrap(), None);
        assert_eq!(fake.sent().len(), 0);
        assert_eq!(model.calls.load(Ordering::SeqCst), 0);

        clock.set("2026-11-09T08:00:01Z");
        tick_until(&mut daemon, || fake.sent().len() == 1).await;
        let sent = fake.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].channel_id, "dm555");
        assert_eq!(sent[0].content, "ok: Morning.");
        let next = daemon
            .wake
            .as_ref()
            .and_then(Wake::armed_at)
            .map(|(at, _)| at);
        assert_eq!(
            next.map(crate::stamp::rfc3339).as_deref(),
            Some("2026-11-10T08:00:00+00:00")
        );

        // More ticks in the same slot run nothing new.
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        assert_eq!(fake.sent().len(), 1);
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);

        // A chat answer goes to its channel, not to the brief.
        let answer = daemon.handle_request(UID, request("m-1", "hello")).await;
        assert_eq!(reply_text(&answer), "ok: hello");
        assert_eq!(fake.sent().len(), 1);

        clock.set("2026-11-10T08:00:01Z");
        tick_until(&mut daemon, || fake.sent().len() == 2).await;
        assert_eq!(fake.sent().len(), 2);
        assert_eq!(model.calls.load(Ordering::SeqCst), 3);
    }

    /// The engine timer fires in the first drive of the new process, before
    /// the daemon arms a wake.
    #[cfg(feature = "discord")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_brief_that_came_due_while_the_daemon_was_down_reaches_the_owner() {
        use littleguy_channels::testing::FakeDiscord;

        let fake = FakeDiscord::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-09T07:00:00Z");
        let config = brief_config("Morning.", Some("discord:555"));
        {
            let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
            daemon.tick().await.unwrap();
        }
        clock.set("2026-11-09T08:05:00Z");
        let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
        tick_until(&mut daemon, || !fake.sent().is_empty()).await;
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        let sent: Vec<String> = fake.sent().into_iter().map(|sent| sent.content).collect();
        assert_eq!(sent, ["ok: Morning."]);
    }

    #[cfg(all(feature = "discord", feature = "slack"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_brief_to_a_slack_user_goes_to_slack() {
        use littleguy_channels::testing::FakeDiscord;
        use littleguy_channels::testing::slack::{APP_TOKEN, BOT_TOKEN, FakeSlack};

        let discord = FakeDiscord::start().await.unwrap();
        let slack = FakeSlack::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-09T07:00:00Z");
        let config = brief_config("Morning <team>.", Some("slack:U555"));
        let mut daemon = brief_daemon(&dir.path().join("lg.db"), &config, &model, &clock, &discord);
        daemon.tick().await.unwrap();
        clock.set("2026-11-09T08:00:01Z");
        // Slack is off at first, so the brief logs and stays unsent.
        tick_until(&mut daemon, || {
            model.calls.load(std::sync::atomic::Ordering::SeqCst) == 1
        })
        .await;
        assert_eq!(
            slack.posted(),
            [] as [littleguy_channels::testing::slack::Posted; 0]
        );
        daemon
            .chats
            .set_slack(SlackApi::new(slack.api_base.clone(), BOT_TOKEN, APP_TOKEN));
        clock.set("2026-11-10T08:00:01Z");
        tick_until(&mut daemon, || slack.posted().len() == 1).await;
        let posted = slack.posted();
        assert_eq!(posted[0].channel, "DU555");
        assert_eq!(posted[0].text, "ok: Morning &lt;team&gt;.");
        assert_eq!(discord.sent(), [] as [littleguy_channels::testing::Sent; 0]);
    }

    #[cfg(feature = "discord")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_quiet_brief_sends_nothing() {
        use littleguy_channels::testing::FakeDiscord;
        use std::sync::atomic::Ordering;

        let fake = FakeDiscord::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-09T07:00:00Z");
        let mut config = brief_config("quiet", Some("discord:555"));
        // The brief opens its store even with memory off.
        config.memory.enabled = false;
        let mut daemon = brief_daemon(&dir.path().join("lg.db"), &config, &model, &clock, &fake);
        daemon.tick().await.unwrap();
        clock.set("2026-11-09T08:00:01Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) == 1).await;
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
        assert_eq!(fake.sent().len(), 0);
    }

    #[cfg(feature = "discord")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_arms_the_same_slot_once() {
        use littleguy_channels::testing::FakeDiscord;
        use std::sync::atomic::Ordering;

        let fake = FakeDiscord::start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(MemoryModel::default());
        let clock = HandClock::at("2026-11-09T07:00:00Z");
        let config = brief_config("Morning.", Some("discord:555"));
        {
            let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
            daemon.tick().await.unwrap();
        }
        clock.set("2026-11-09T07:30:00Z");
        let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
        // The new daemon arms the same slot. The engine takes it once.
        assert!(daemon.arm_wake().await.unwrap().is_some());
        clock.set("2026-11-09T08:00:01Z");
        tick_until(&mut daemon, || fake.sent().len() == 1).await;
        for _ in 0..3 {
            daemon.tick().await.unwrap();
        }
        assert_eq!(fake.sent().len(), 1);
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_bad_brief_schedule_is_refused_at_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut bad = brief_config("Morning.", None);
        if let Some(brief) = bad.brief.as_mut() {
            brief.timezone = String::from("Mars/Olympus");
        }
        let Err(error) = Daemon::open(
            &dir.path().join("lg.db"),
            &bad,
            Arc::new(OfflineModel::new()),
            UID,
            false,
        ) else {
            panic!("a bad brief schedule opened");
        };
        assert!(format!("{error:#}").contains("brief.schedule"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_workspace_file_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let open =
            || Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        {
            let mut daemon = open();
            let saved = daemon
                .handle_request(UID, request("w-1", "save notes/tea.md green tea"))
                .await;
            assert_eq!(reply_text(&saved), "noted");
        }
        assert!(crate::tools::workspace_for(&db).is_dir());
        let mut daemon = open();
        let shown = daemon
            .handle_request(UID, request("w-2", "show notes/tea.md"))
            .await;
        assert_eq!(reply_text(&shown), "green tea");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_tool_result_reaches_the_model_whole() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        // Longer than the engine's own cut of a tool result.
        let long = "tea.".repeat(autumn_harvest_agent::harness::DEFAULT_TOOL_OUTPUT_LIMIT);
        daemon
            .handle_request(UID, request("l-1", &format!("save notes/long.md {long}")))
            .await;
        let shown = daemon
            .handle_request(UID, request("l-2", "show notes/long.md"))
            .await;
        assert_eq!(reply_text(&shown).len(), long.len(), "the read is whole");
    }

    /// Whether each snapshot of the workspace beside `db` is a codec
    /// envelope. The workspace must have one or more.
    #[cfg(feature = "sealed-keys")]
    fn all_snapshots_encrypted(db: &Path) -> bool {
        let files: Vec<_> = std::fs::read_dir(crate::tools::workspace_for(db))
            .unwrap()
            .flat_map(|scope| std::fs::read_dir(scope.unwrap().path()).unwrap())
            .map(|file| std::fs::read(file.unwrap().path()).unwrap())
            .collect();
        assert_ne!(files.len(), 0, "the workspace has a snapshot");
        files.iter().all(|bytes| {
            serde_json::from_slice(bytes)
                .is_ok_and(|value| autumn_harvest::payload_codec::is_codec_envelope(&value))
        })
    }

    /// A workspace from before the key loads, and one read encrypts it. A
    /// rotation of the ring keeps it (ADR
    /// `the-workspace-is-encrypted-at-rest`).
    #[cfg(feature = "sealed-keys")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_plain_workspace_is_encrypted_after_a_read_and_survives_a_rotation() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let key = |byte: u8| base64::engine::general_purpose::STANDARD.encode([byte; 32]);
        let open = |vars: Vec<(&'static str, String)>| {
            let env: crate::house_keys::Env = Arc::new(move |name: &str| {
                let found = vars.iter().find(|(var, _)| *var == name);
                found.map(|(_, value)| value.clone())
            });
            let extras = Extras {
                keys: Arc::new(crate::house_keys::HouseKeys::open(&db, &env).unwrap()),
                ..Extras::default()
            };
            let model = Arc::new(MemoryModel::default());
            Daemon::open_with(&db, &config(), model, UID, false, extras).unwrap()
        };
        let listed = |response: &Response| matches!(response, Response::Workspace { files } if files.len() == 1);

        let mut daemon = open(Vec::new());
        daemon
            .handle_request(UID, request("w-1", "save notes/tea.md green tea"))
            .await;
        assert!(!all_snapshots_encrypted(&db));
        drop(daemon);

        let mut daemon = open(vec![(crate::house_keys::KEY_VAR, key(1))]);
        assert!(listed(
            &daemon.handle_request(UID, Request::Workspace).await
        ));
        assert!(!all_snapshots_encrypted(&db), "a page writes nothing");
        let shown = daemon
            .handle_request(UID, request("w-2", "show notes/tea.md"))
            .await;
        assert_eq!(reply_text(&shown), "green tea");
        assert!(all_snapshots_encrypted(&db));
        drop(daemon);

        let mut daemon = open(vec![
            (crate::house_keys::KEY_VAR, key(2)),
            (crate::house_keys::KEY_ID_VAR, String::from("k2")),
            (crate::house_keys::RETIRED_VAR, format!("k1={}", key(1))),
        ]);
        assert!(listed(
            &daemon.handle_request(UID, Request::Workspace).await
        ));
        let saved = daemon
            .handle_request(UID, request("w-3", "save notes/tea.md black tea"))
            .await;
        assert_eq!(reply_text(&saved), "noted");
        assert!(all_snapshots_encrypted(&db));
        let shown = daemon
            .handle_request(UID, request("w-4", "show notes/tea.md"))
            .await;
        assert_eq!(reply_text(&shown), "black tea");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_the_workspace_and_no_one_else() {
        use crate::protocol::WorkspaceEntry;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        assert_eq!(
            daemon.handle_request(UID, Request::Workspace).await,
            Response::Workspace { files: Vec::new() }
        );
        daemon
            .handle_request(UID, request("w-1", "save notes/tea.md green tea"))
            .await;
        assert_eq!(
            daemon.handle_request(UID, Request::Workspace).await,
            Response::Workspace {
                files: vec![WorkspaceEntry {
                    path: String::from("notes/tea.md"),
                    bytes: 9,
                }]
            }
        );
        let file = |path: &str| Request::WorkspaceFile {
            path: path.to_owned(),
        };
        assert_eq!(
            daemon.handle_request(UID, file("notes/tea.md")).await,
            Response::WorkspaceFile {
                path: String::from("notes/tea.md"),
                bytes: 9,
                text: Some(String::from("green tea")),
            }
        );
        let missing = daemon.handle_request(UID, file("notes/none.md")).await;
        assert!(matches!(
            missing,
            Response::Error { message } if message == "the workspace has no file notes/none.md"
        ));
        for request in [Request::Workspace, file("notes/tea.md")] {
            assert!(matches!(
                daemon.handle_request(UID + 1, request).await,
                Response::Error { message } if message == "only the owner of the daemon may do that"
            ));
        }
    }

    /// The usage of a reply. The failure does not print the response: some
    /// responses carry a secret, such as the token of a link.
    fn usage_of(response: &Response) -> crate::protocol::Usage {
        match response {
            Response::Reply {
                usage: Some(usage), ..
            } => *usage,
            _ => panic!("the response is not a reply with usage"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_carries_the_usage_of_its_own_op() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        let first = daemon.handle_request(UID, request("u-1", "hello")).await;
        assert_eq!(
            usage_of(&first),
            crate::protocol::Usage {
                calls: 1,
                input_tokens: 1,
                output_tokens: 1,
                cost_usd_micros: 0,
                unpriced_calls: 1,
            }
        );
        // A tool call takes two model calls. The usage counts this op only,
        // not the op before it.
        let second = daemon
            .handle_request(UID, request("u-2", "remember tea"))
            .await;
        assert_eq!(usage_of(&second).calls, 2);
        assert_eq!(usage_of(&second).input_tokens, 2);
        // A duplicate ran nothing, so it carries no usage.
        let again = daemon.handle_request(UID, request("u-1", "hello")).await;
        assert!(
            matches!(again, Response::Duplicate { .. }),
            "a repeated id gets a duplicate"
        );
    }

    /// A model with a price: 3 micro dollars per input token and 15 per
    /// output token. Each call reads 100 tokens and writes 20.
    #[derive(Debug)]
    struct PricedModel;

    impl AgentModel for PricedModel {
        fn chat<'a>(
            &'a self,
            _request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            Box::pin(async move {
                Ok(autumn_harvest_agent::ChatResponse {
                    content: vec![autumn_harvest_agent::ContentPart::Text(String::from("ok"))],
                    stop_reason: autumn_harvest_agent::StopReason::EndTurn,
                    usage: autumn_harvest_agent::TokenUsage::new(100, 20),
                })
            })
        }

        fn model_id(&self) -> Option<&str> {
            Some("priced-test")
        }

        fn cost_usd_micros(&self, usage: &autumn_harvest_agent::TokenUsage) -> Option<u64> {
            Some(u64::from(usage.input_tokens) * 3 + u64::from(usage.output_tokens) * 15)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_carries_the_cost_of_a_priced_model() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = Daemon::open(&db, &config(), Arc::new(PricedModel), UID, false).unwrap();
        let reply = daemon.handle_request(UID, request("p-1", "hello")).await;
        assert_eq!(
            usage_of(&reply),
            crate::protocol::Usage {
                calls: 1,
                input_tokens: 100,
                output_tokens: 20,
                cost_usd_micros: 100 * 3 + 20 * 15,
                unpriced_calls: 0,
            }
        );
    }

    /// Issue 591: the client takes the start of the window before the daemon
    /// takes its own time, so an equal window looked longer.
    #[cfg(feature = "self-debug")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_spend_window_equal_to_the_kept_days_is_not_partial() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let config = config();
        let mut daemon = Daemon::open(&db, &config, Arc::new(PricedModel), UID, false).unwrap();
        daemon.handle_request(UID, request("w-1", "hello")).await;
        let day_ms = 24 * 60 * 60 * 1000;
        let keep_days = i64::from(config.runs.keep_days);
        // The request took 5 seconds to arrive.
        let asked_ms = Timestamp::now().as_millisecond() - 5_000;
        for (days, expected) in [
            (keep_days - 1, false),
            (keep_days, false),
            (keep_days + 1, true),
        ] {
            let since_ms = asked_ms - days * day_ms;
            let Response::Spend { partial, .. } = daemon
                .handle_request(UID, Request::Spend { since_ms })
                .await
            else {
                panic!("no spend");
            };
            assert_eq!(partial, expected, "{days} days");
        }
    }

    #[cfg(feature = "self-debug")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_the_spend_of_each_model_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = Daemon::open(&db, &config(), Arc::new(PricedModel), UID, false).unwrap();
        let spend = |since_ms| Request::Spend { since_ms };
        assert_eq!(
            daemon.handle_request(UID, spend(0)).await,
            Response::Spend {
                since_ms: 0,
                models: Vec::new(),
                partial: true,
                threads: Vec::new(),
            }
        );
        daemon.handle_request(UID, request("s-1", "hello")).await;
        daemon.handle_request(UID, request("s-2", "again")).await;
        let Response::Spend { models, .. } = daemon.handle_request(UID, spend(0)).await else {
            panic!("no spend");
        };
        assert_eq!(models.len(), 1);
        let row = &models[0];
        assert_eq!(row.model, "priced-test");
        assert_eq!(
            (row.calls, row.input_tokens, row.output_tokens),
            (2, 200, 40)
        );
        assert_eq!(row.cost_usd_micros, 2 * (100 * 3 + 20 * 15));
        assert_eq!(row.unpriced_calls, 0);
        // A window that starts after the calls holds none.
        let later = i64::MAX / 2;
        assert_eq!(
            daemon.handle_request(UID, spend(later)).await,
            Response::Spend {
                since_ms: later,
                models: Vec::new(),
                partial: false,
                threads: Vec::new(),
            }
        );
        assert!(matches!(
            daemon.handle_request(UID + 1, spend(0)).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[cfg(feature = "rhythm")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_when_they_write_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("cli-1-1", "tea")).await;
        daemon
            .handle_request(UID, request("cli-2-1", "more tea"))
            .await;
        let rhythm = Request::Rhythm { days: Some(2) };
        let Response::Rhythm {
            days,
            rhythm: found,
            partial,
            heartbeat,
            ..
        } = daemon.handle_request(UID, rhythm.clone()).await
        else {
            panic!("no rhythm");
        };
        assert_eq!(days, 2);
        assert!(!partial);
        assert_eq!(found.turns, 2, "both turns count, in one hour of one day");
        assert_eq!(found.days, 1);
        assert_eq!(found.most(), 2);
        assert_eq!(found.quiet, None, "two turns tell no quiet hours");
        assert_eq!(heartbeat, None, "the config has no heartbeat");
        assert!(matches!(
            daemon.handle_request(UID + 1, rhythm).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[cfg(feature = "shelf")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_the_shelf_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("cli-1-1", "tea")).await;
        let shelf = Request::Shelf { days: Some(7) };
        assert!(
            matches!(
                daemon.handle_request(UID, shelf.clone()).await,
                Response::Off { message } if message.contains("skills")
            ),
            "the plain config has no [refine], so the skills are off"
        );
        assert!(matches!(
            daemon.handle_request(UID + 1, shelf).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[cfg(feature = "sources")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_the_sources_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("cli-1-1", "tea")).await;
        let sources = Request::Sources { days: Some(7) };
        assert!(matches!(
            daemon.handle_request(UID, sources.clone()).await,
            Response::Sources {
                days: 7,
                partial: false,
                ..
            }
        ));
        assert!(matches!(
            daemon.handle_request(UID + 1, sources).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[cfg(feature = "brief-wait")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_how_long_the_brief_waited_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        daemon.handle_request(UID, request("cli-1-1", "tea")).await;
        let wait = Request::BriefWait { days: Some(3) };
        let Response::BriefWait {
            days,
            partial,
            brief,
            wait: found,
            ..
        } = daemon.handle_request(UID, wait.clone()).await
        else {
            panic!("no brief wait");
        };
        assert_eq!(days, 3);
        assert!(!partial);
        assert_eq!(brief, None, "the config has no brief");
        assert_eq!(found.mornings, Vec::new());
        assert!(matches!(
            daemon.handle_request(UID + 1, wait).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[cfg(feature = "diary")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_reads_what_today_cost_in_the_diary_and_no_one_else() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon = Daemon::open(&db, &config(), Arc::new(PricedModel), UID, false).unwrap();
        let diary = Request::Diary { days: Some(3) };
        daemon.handle_request(UID, request("d-1", "hello")).await;
        daemon.handle_request(UID, request("d-2", "again")).await;
        let Response::Diary { days, .. } = daemon.handle_request(UID, diary.clone()).await else {
            panic!("no diary");
        };
        assert_eq!(days.len(), 3);
        // Both calls land today, and today fills the bar.
        assert_eq!(days[0].calls, 2);
        assert_eq!(days[0].cost_usd_micros, 2 * (100 * 3 + 20 * 15));
        assert_eq!(days[0].bar, 100);
        assert!(days[1..].iter().all(|day| day.calls == 0 && day.bar == 0));
        assert!(matches!(
            daemon.handle_request(UID + 1, diary).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
    }

    #[test]
    fn a_page_shows_only_text_that_is_not_too_large() {
        assert_eq!(shown_text(b"tea").as_deref(), Some("tea"));
        assert_eq!(shown_text(&[0xff, 0xfe]), None);
        assert_eq!(shown_text(&vec![b'a'; MAX_SHOWN_BYTES + 1]), None);
        assert!(shown_text(&vec![b'a'; MAX_SHOWN_BYTES]).is_some());
    }

    #[cfg(feature = "self-debug")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_assistant_reads_the_config_it_runs_with() {
        let dir = tempfile::tempdir().unwrap();
        let mut beating = config();
        beating.heartbeat = Some(littleguy_core::HeartbeatConfig {
            every_minutes: 45,
            quiet: None,
            timezone: String::from("UTC"),
            research: true,
            deliver: littleguy_core::HeartbeatDelivery::Web,
            prompt: String::from("check in"),
        });
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &beating,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap();
        let seen = daemon
            .handle_request(UID, request("k-1", "use config_summary {}"))
            .await;
        let text = reply_text(&seen);
        assert!(
            text.contains(r#""every_minutes":45"#),
            "the heartbeat is on"
        );
        assert!(text.contains(r#""refine":null"#), "refine is absent");
    }

    /// The `config_summary` value that the assistant reads now.
    #[cfg(feature = "self-debug")]
    async fn summary_seen(daemon: &mut Daemon, key: &str) -> serde_json::Value {
        let seen = daemon
            .handle_request(UID, request(key, "use config_summary {}"))
            .await;
        let text = reply_text(&seen);
        let json = text.strip_prefix("log: ").unwrap_or(text);
        serde_json::from_str(json).unwrap()
    }

    #[cfg(feature = "self-debug")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reload_keeps_the_boot_and_the_summary_names_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap();
        let before = summary_seen(&mut daemon, "b-1").await;
        let boot = crate::config_view::Boot::this_process();
        assert_eq!(before["boot"]["id"], boot.id.as_str());
        assert_eq!(before["build"]["version"], crate::config_view::VERSION);
        // A live change rebuilds the tool. It must not stamp a new boot.
        std::thread::sleep(Duration::from_millis(5));
        config.max_steps = Some(7);
        let merge = daemon.reload(config).unwrap();
        assert!(!merge.is_empty(), "the reload rebuilt the tools");
        let after = summary_seen(&mut daemon, "b-2").await;
        assert_eq!(after["agent"]["max_steps"], 7, "the reload applied");
        assert_eq!(after["boot"], before["boot"], "a reload is not a restart");
    }

    #[cfg(feature = "self-debug")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_assistant_reads_its_own_runs_and_usage_but_no_message() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        daemon
            .handle_request(UID, request("r-1", "my secret is plum"))
            .await;
        let runs = daemon
            .handle_request(
                UID,
                request("r-2", r#"use run_log {"view": "runs", "limit": 5}"#),
            )
            .await;
        let runs: serde_json::Value =
            serde_json::from_str(reply_text(&runs).strip_prefix("log: ").unwrap()).unwrap();
        let first = &runs["runs"][0];
        assert!(first["workflow"].is_string(), "{runs}");
        assert!(first["state"].is_string(), "{runs}");
        assert!(first["started"].is_string(), "{runs}");
        assert!(
            !runs.to_string().contains("plum"),
            "a run shows no message: {runs}"
        );

        let usage = daemon
            .handle_request(UID, request("r-3", "use model_usage {\"hours\": 1}"))
            .await;
        let usage: serde_json::Value =
            serde_json::from_str(reply_text(&usage).strip_prefix("log: ").unwrap()).unwrap();
        let calls: i64 = usage["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model["calls"].as_i64().unwrap())
            .sum();
        assert!(
            calls >= 4,
            "each model turn so far is in the ledger: {usage}"
        );

        // A placeholder of the mask, copied into a call, never runs (issue
        // #261).
        #[cfg(feature = "masking")]
        {
            let copied = daemon
                .handle_request(
                    UID,
                    request(
                        "r-3b",
                        r#"use run_log {"view": "[littleguy hid this text from an earlier call to save room: 3000 characters. The call had the full text.]"}"#,
                    ),
                )
                .await;
            assert!(
                reply_text(&copied).contains("Give the full text"),
                "the tool refuses the copy"
            );
        }

        let failed = daemon
            .handle_request(UID, request("r-4", r#"use run_log {"view": "failures"}"#))
            .await;
        assert_eq!(reply_text(&failed), "log: {\"failures\":[]}");
    }

    #[cfg(not(feature = "plans"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_build_without_plans_says_so_and_has_no_goal_tools() {
        use crate::protocol::PlanDecision;
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config(),
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap();
        let Response::Off { message } = daemon.handle_request(UID, Request::Plans).await else {
            panic!("the listing is not off");
        };
        assert!(message.contains("`plans` feature"));
        let decide = Request::Decide {
            decision: PlanDecision::Accept,
            id: 1,
        };
        assert!(matches!(
            daemon.handle_request(UID, decide).await,
            Response::Error { .. }
        ));
        let tried = daemon
            .handle_request(
                UID,
                request(
                    "p-1",
                    r#"use plan {"action": "add_idea", "title": "T", "body": "B"}"#,
                ),
            )
            .await;
        assert!(!reply_text(&tried).starts_with("ok"));
    }

    // Issue #140: a huge check interval is refused, and a goal at the
    // bound accepts and lists.
    #[cfg(feature = "plans")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_goal_check_past_one_year_is_refused_and_the_plans_still_list() {
        use crate::protocol::PlanDecision;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        let huge = daemon
            .handle_request(
                UID,
                request(
                    "p-1",
                    r#"use plan {"action": "propose_goal", "title": "g", "why": "w", "check_every_minutes": 200000000000000}"#,
                ),
            )
            .await;
        assert!(reply_text(&huge).contains("at most one year"));
        let year = daemon
            .handle_request(
                UID,
                request(
                    "p-2",
                    r#"use plan {"action": "propose_goal", "title": "g", "why": "w", "check_every_minutes": 525600}"#,
                ),
            )
            .await;
        assert_eq!(reply_text(&year), r#"log: {"goal":1,"status":"proposed"}"#);
        let accept = Request::Decide {
            decision: PlanDecision::Accept,
            id: 1,
        };
        let Response::Plans { goals, .. } = daemon.handle_request(UID, accept).await else {
            panic!("the accept failed");
        };
        assert_eq!(goals[0].status, "active");
        assert_eq!(goals[0].check_every_minutes, Some(525_600));
        assert!(matches!(
            daemon.handle_request(UID, Request::Plans).await,
            Response::Plans { .. }
        ));
    }

    #[cfg(feature = "plans")]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_idea_becomes_a_goal_only_when_the_owner_accepts() {
        use crate::protocol::PlanDecision;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        let said = |response: &Response| reply_text(response).to_owned();
        let filed = daemon
            .handle_request(
                UID,
                request(
                    "p-1",
                    r#"use plan {"action": "add_idea", "title": "Docs links", "body": "They rot."}"#,
                ),
            )
            .await;
        assert_eq!(said(&filed), r#"log: {"idea":1}"#);
        daemon
            .handle_request(
                UID,
                request(
                    "p-2",
                    r#"use plan {"action": "research_idea", "idea": 1, "note": "3 are broken."}"#,
                ),
            )
            .await;
        let proposed = daemon
            .handle_request(
                UID,
                request(
                    "p-3",
                    r#"use plan {"action": "propose_goal", "title": "Fix links", "why": "Dead ends.", "check_every_minutes": 60, "from_idea": 1}"#,
                ),
            )
            .await;
        assert_eq!(said(&proposed), r#"log: {"goal":1,"status":"proposed"}"#);

        let Response::Plans { goals, ideas, .. } = daemon.handle_request(UID, Request::Plans).await
        else {
            panic!("no plans");
        };
        assert_eq!(
            (goals[0].status.as_str(), goals[0].idea),
            ("proposed", Some(1))
        );
        assert_eq!(ideas[0].notes[0].text, "3 are broken.");

        let accept = Request::Decide {
            decision: PlanDecision::Accept,
            id: 1,
        };
        for request in [Request::Plans, accept.clone()] {
            assert!(matches!(
                daemon.handle_request(UID + 1, request).await,
                Response::Error { message } if message == "only the owner of the daemon may do that"
            ));
        }
        let Response::Plans { goals, ideas, .. } = daemon.handle_request(UID, accept.clone()).await
        else {
            panic!("the accept failed");
        };
        assert_eq!(goals[0].status, "active");
        assert_eq!(goals[0].check_every_minutes, Some(60));
        assert_eq!(ideas, [], "the idea is promoted");
        assert!(matches!(
            daemon.handle_request(UID, accept).await,
            Response::Error { message } if message == "1 is not a proposed goal"
        ));

        daemon
            .handle_request(
                UID,
                request(
                    "p-4",
                    r#"use plan {"action": "goal_progress", "goal": 1, "note": "Fixed.", "finished": true}"#,
                ),
            )
            .await;
        assert_eq!(
            daemon.handle_request(UID, Request::Plans).await,
            Response::Plans {
                goals: Vec::new(),
                ideas: Vec::new(),
                answered: Vec::new(),
            }
        );
    }

    #[cfg(feature = "plans")]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answered_idea_leaves_the_open_list_until_the_owner_reopens_it() {
        use crate::protocol::PlanDecision;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        for (id, text) in [
            (
                "p-1",
                r#"use plan {"action": "add_idea", "title": "Docs links", "body": "Do they rot?"}"#,
            ),
            (
                "p-2",
                r#"use plan {"action": "add_idea", "title": "Other", "body": "Still open."}"#,
            ),
        ] {
            daemon.handle_request(UID, request(id, text)).await;
        }
        let concluded = daemon
            .handle_request(
                UID,
                request(
                    "p-3",
                    r#"use plan {"action": "conclude_idea", "idea": 1, "note": "No: all links resolve."}"#,
                ),
            )
            .await;
        assert_eq!(
            reply_text(&concluded),
            r#"log: {"idea":1,"status":"answered"}"#
        );

        // The assistant's listing names it, and carries no body or notes.
        let listed = daemon
            .handle_request(UID, request("p-4", "use list_plans {}"))
            .await;
        let listing: serde_json::Value =
            serde_json::from_str(reply_text(&listed).trim_start_matches("log: ")).unwrap();
        assert_eq!(listing["ideas"].as_array().unwrap().len(), 1);
        assert_eq!(listing["ideas"][0]["id"], 2);
        assert_eq!(
            listing["answered_ideas"],
            serde_json::json!([{"id": 1, "title": "Docs links"}])
        );

        // The owner sees it, with its closing note.
        let Response::Plans {
            ideas, answered, ..
        } = daemon.handle_request(UID, Request::Plans).await
        else {
            panic!("no plans");
        };
        assert_eq!(ideas.iter().map(|idea| idea.id).collect::<Vec<_>>(), [2]);
        assert_eq!(answered[0].id, 1);
        assert_eq!(answered[0].notes[0].text, "No: all links resolve.");

        let reopen = |id| Request::Decide {
            decision: PlanDecision::ReopenIdea,
            id,
        };
        assert!(matches!(
            daemon.handle_request(UID + 1, reopen(1)).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
        assert!(matches!(
            daemon.handle_request(UID, reopen(2)).await,
            Response::Error { message } if message == "2 is not an answered idea"
        ));
        let Response::Plans {
            ideas, answered, ..
        } = daemon.handle_request(UID, reopen(1)).await
        else {
            panic!("the reopen failed");
        };
        assert_eq!(ideas.iter().map(|idea| idea.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(answered, []);
    }

    /// A model whose council members vote `accept`, and that answers the
    /// assistant as [`MemoryModel`] does.
    #[cfg(feature = "council")]
    #[derive(Debug, Default)]
    struct CouncilModel {
        inner: MemoryModel,
        accept: std::sync::atomic::AtomicBool,
        /// Only the first member accepts: a split vote.
        split: std::sync::atomic::AtomicBool,
        votes: std::sync::atomic::AtomicU64,
        briefs: std::sync::Mutex<Vec<String>>,
    }

    #[cfg(feature = "council")]
    impl AgentModel for CouncilModel {
        fn chat<'a>(
            &'a self,
            request: &'a autumn_harvest_agent::ChatRequest,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
        > {
            use std::sync::atomic::Ordering;
            let council = request
                .messages
                .first()
                .is_some_and(|first| MemoryModel::text(first).starts_with("You sit on a council"));
            if !council {
                return self.inner.chat(request);
            }
            assert!(request.tools.is_empty(), "a member has no tools");
            self.votes.fetch_add(1, Ordering::SeqCst);
            if let Some(brief) = request.messages.get(1) {
                self.briefs.lock().unwrap().push(MemoryModel::text(brief));
            }
            let first = request.draw.is_none_or(|draw| draw.get() == 0);
            let accept =
                self.accept.load(Ordering::SeqCst) && (first || !self.split.load(Ordering::SeqCst));
            Box::pin(async move {
                Ok(autumn_harvest_agent::ChatResponse {
                    content: vec![autumn_harvest_agent::ContentPart::Text(format!(
                        r#"{{"accept": {accept}, "reason": "It fits the charter."}}"#
                    ))],
                    stop_reason: autumn_harvest_agent::StopReason::EndTurn,
                    usage: autumn_harvest_agent::TokenUsage::new(1, 1),
                })
            })
        }
    }

    /// A daemon with `council` in `config`, on a model whose members
    /// accept, with its skills folder in `dir`.
    #[cfg(feature = "council")]
    fn council_daemon(
        dir: &Path,
        mut config: Config,
        council: littleguy_core::CouncilConfig,
    ) -> (Daemon, Arc<CouncilModel>) {
        config.council = Some(council);
        let model = Arc::new(CouncilModel::default());
        model
            .accept
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let daemon = Daemon::open(
            &dir.join("lg.db"),
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(dir.join("skills"));
        (daemon, model)
    }

    /// Ends the next eval run of a skill draft with a gain, as the runner
    /// does after its trials.
    #[cfg(feature = "council")]
    fn end_next_run_with_a_gain(stores: &SqliteStores) {
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let gain = littleguy_stores::skill_evals::Ending {
            state: "gain",
            with_mean: Some(1000),
            without_mean: Some(0),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, gain, 1).unwrap());
    }

    #[cfg(feature = "council")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_council_decides_clean_proposals_and_leaves_tainted_ones() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        let council = littleguy_core::CouncilConfig {
            accept: vec![
                littleguy_core::CouncilAccepts::Goals,
                littleguy_core::CouncilAccepts::Skills,
            ],
            members: 3,
            charter: Some(String::from("Zara, a rogue who wants the crown.")),
            tainted: Vec::new(),
            split: littleguy_core::CouncilSplit::Decline,
        };
        let (mut daemon, model) = council_daemon(dir.path(), with_refine, council);
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());

        // A clean proposal: no outside text in the run.
        daemon
            .handle_request(
                UID,
                request(
                    "c-1",
                    r#"use plan {"action": "propose_goal", "title": "Steal the seal", "why": "The crown needs it."}"#,
                ),
            )
            .await;
        daemon.tick().await.unwrap();
        assert_eq!(model.votes.load(Ordering::SeqCst), 3, "three members voted");
        let plans = stores.plans().unwrap();
        assert_eq!(plans.goals[0].status.as_str(), "active");
        assert!(
            plans.goals[0].notes[0]
                .text
                .starts_with("Accepted by the council")
        );

        // A clean skill draft is accepted, written by the council.
        daemon
            .handle_request(
                UID,
                request(
                    "c-2",
                    r#"use propose_skill {"name": "pick-a-lock", "description": "Open a lock.", "body": "1. Listen.", "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["web_fetch"]}], "check": "c", "boundary": "b"}, "scope": "procedure", "null_hypothesis": "I did it by hand.", "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}]}"#,
                ),
            )
            .await;
        // The council decides a skill draft only once its evals show a
        // gain (ADR `a-skill-proves-its-gain`).
        end_next_run_with_a_gain(&stores);
        daemon.tick().await.unwrap();
        let written = std::fs::read_to_string(shelf.join("pick-a-lock/SKILL.md")).unwrap();
        assert!(written.contains("author: council"));

        // A declined proposal closes.
        model.accept.store(false, Ordering::SeqCst);
        daemon
            .handle_request(
                UID,
                request(
                    "c-3",
                    r#"use plan {"action": "propose_goal", "title": "Burn the inn", "why": "Fun."}"#,
                ),
            )
            .await;
        daemon.tick().await.unwrap();
        let declined = stores.plans().unwrap();
        assert!(
            declined
                .goals
                .iter()
                .all(|goal| goal.title != "Burn the inn")
        );

        // list_plans carries untrusted input, so the run is tainted now, and
        // its next proposal waits for the owner.
        model.accept.store(true, Ordering::SeqCst);
        daemon
            .handle_request(UID, request("c-4", "use list_plans {}"))
            .await;
        daemon
            .handle_request(
                UID,
                request(
                    "c-5",
                    r#"use plan {"action": "propose_goal", "title": "Read the letter", "why": "A page said so."}"#,
                ),
            )
            .await;
        let before = model.votes.load(Ordering::SeqCst);
        daemon.tick().await.unwrap();
        assert_eq!(
            model.votes.load(Ordering::SeqCst),
            before,
            "no vote on a tainted one"
        );
        let waiting = stores.plans().unwrap();
        let letter = waiting
            .goals
            .iter()
            .find(|goal| goal.title == "Read the letter")
            .unwrap();
        assert_eq!(letter.status.as_str(), "proposed");
        assert_eq!(stores.council_log(10).unwrap().len(), 3);
    }

    #[cfg(feature = "council")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_council_model_decides_tainted_goals_and_leaves_a_split_to_the_owner() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        with_refine.council = Some(littleguy_core::CouncilConfig {
            accept: vec![littleguy_core::CouncilAccepts::Goals],
            members: 3,
            charter: None,
            tainted: vec![littleguy_core::CouncilAccepts::Goals],
            split: littleguy_core::CouncilSplit::Owner,
        });
        // The assistant has a plain model. Only the council model votes.
        let council = Arc::new(CouncilModel::default());
        council.accept.store(true, Ordering::SeqCst);
        let extras = Extras {
            council: Some(Arc::clone(&council) as Arc<dyn AgentModel>),
            ..Extras::default()
        };
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
            extras,
        )
        .unwrap();
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());

        // A goal from a run that read outside text goes to the council.
        daemon
            .handle_request(UID, request("t-1", "use list_plans {}"))
            .await;
        daemon
            .handle_request(
                UID,
                request(
                    "t-2",
                    r#"use plan {"action": "propose_goal", "title": "Read the letter", "why": "A page said so."}"#,
                ),
            )
            .await;
        assert_eq!(daemon.waiting().unwrap().goals, 0, "the council has it");
        daemon.tick().await.unwrap();
        assert_eq!(council.votes.load(Ordering::SeqCst), 3);
        assert!(
            council.briefs.lock().unwrap()[0].contains("read outside text"),
            "each member hears where it came from"
        );
        let goal = |title: &str| {
            stores
                .plans()
                .unwrap()
                .goals
                .into_iter()
                .find(|goal| goal.title == title)
                .unwrap()
        };
        assert_eq!(goal("Read the letter").status.as_str(), "active");

        // One accept of three is a split: the owner decides it.
        council.split.store(true, Ordering::SeqCst);
        daemon
            .handle_request(
                UID,
                request(
                    "t-3",
                    r#"use plan {"action": "propose_goal", "title": "Steal the seal", "why": "The crown."}"#,
                ),
            )
            .await;
        daemon.tick().await.unwrap();
        assert_eq!(goal("Steal the seal").status.as_str(), "proposed");
        assert_eq!(stores.council_log(1).unwrap()[0].outcome, "escalated");
        let waiting = daemon.hook_status().waiting.unwrap();
        assert_eq!(waiting.goals, 1, "it waits for the owner now");
        daemon.tick().await.unwrap();
        assert_eq!(
            council.votes.load(Ordering::SeqCst),
            6,
            "it is decided once"
        );
    }

    #[cfg(feature = "council")]
    #[tokio::test(flavor = "multi_thread")]
    async fn without_the_rule_of_two_the_council_decides_nothing() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let mut blind = config();
        blind.flow.rule_of_two = false;
        let council = littleguy_core::CouncilConfig {
            accept: vec![littleguy_core::CouncilAccepts::Goals],
            members: 1,
            charter: None,
            tainted: Vec::new(),
            split: littleguy_core::CouncilSplit::Decline,
        };
        let (mut daemon, model) = council_daemon(dir.path(), blind, council);
        daemon
            .handle_request(
                UID,
                request(
                    "b-1",
                    r#"use plan {"action": "propose_goal", "title": "T", "why": "W"}"#,
                ),
            )
            .await;
        daemon.tick().await.unwrap();
        assert_eq!(
            model.votes.load(Ordering::SeqCst),
            0,
            "no taint is seen, so none is trusted"
        );
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        assert_eq!(stores.plans().unwrap().goals[0].status.as_str(), "proposed");
    }

    /// A dry run of the vet answers beside the loop, as the loop does.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dry_run_of_the_vet_answers_beside_the_loop() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        crate::skills::write(&shelf, "tidy", "Sort the notes.", "1. Sort.", "mark").unwrap();
        daemon.publish();
        let vet = Request::VetKept { name: None };
        let beside = daemon.reads().answer(UID, &vet).await;
        let Some(Response::KeptVets { vets, .. }) = &beside else {
            panic!("not answered beside the loop: {beside:?}");
        };
        assert_eq!(vets.len(), 1);
        assert_eq!(vets[0].vet.verdict, "clear");
        let Response::KeptVets { vets: looped, .. } = daemon.handle_request(UID, vet).await else {
            panic!("the loop answers the dry run too");
        };
        // Each run stamps its own time, so the two compare by verdict.
        let verdicts = |vets: &[crate::protocol::KeptVetEntry]| -> Vec<(String, String)> {
            vets.iter()
                .map(|kept| (kept.name.clone(), kept.vet.verdict.clone()))
                .collect()
        };
        assert_eq!(verdicts(vets), verdicts(&looped));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_draft_close_to_a_skill_is_refused_unless_littleguy_says_it_differs() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        crate::skills::write(
            &shelf,
            "read-a-page",
            "Read one web page.",
            "1. Fetch.",
            "mark",
        )
        .unwrap();
        daemon.tick().await.unwrap();

        // list_plans shows the skill, so a draft need not repeat it.
        let listed = daemon
            .handle_request(UID, request("d-1", "use list_plans {}"))
            .await;
        assert!(reply_text(&listed).contains(r#""name":"read-a-page""#));

        let draft = |id: &'static str, extra: &str| {
            request(
                id,
                &format!(
                    r#"use propose_skill {{"name": "read-a-web-page", "description": "Read a page.", "body": "1. Fetch.", "record": {{"trigger": "t", "steps": [{{"verb": "v", "tools": ["web_fetch"]}}], "check": "c", "boundary": "b"}}, "scope": "procedure", "null_hypothesis": "I did it by hand.", "evals": [{{"task": "Do it.", "checks": [{{"contains": "done"}}], "differs": "It asks for one word."}}]{extra}}}"#
                ),
            )
        };
        let refused = daemon.handle_request(UID, draft("d-2", "")).await;
        assert!(reply_text(&refused).contains("close to `read-a-page`"));
        let drafts = |response: Response| match response {
            Response::Skills { drafts, .. } => drafts.len(),
            _ => usize::MAX,
        };
        assert_eq!(
            drafts(daemon.handle_request(UID, Request::Skills).await),
            0,
            "a refused draft is not stored"
        );

        // littleguy checked, and its skill is a different one.
        let kept = daemon
            .handle_request(
                UID,
                draft("d-3", r#", "not_a_duplicate_of": ["read-a-page"]"#),
            )
            .await;
        assert!(reply_text(&kept).starts_with("log: "));
        assert_eq!(drafts(daemon.handle_request(UID, Request::Skills).await), 1);
    }

    /// Only a core skill reaches the system prompt. A new skill that is not
    /// core leaves the prompt byte for byte as it was. `discover_skills`
    /// finds it, and `load_skill` reads it (ADR `skills-behind-a-catalog`).
    /// The engine builds the listing here, so a change of its form fails
    /// this test.
    #[cfg(feature = "skill-catalog")]
    #[tokio::test(flavor = "multi_thread")]
    async fn only_core_skills_reach_the_prompt_and_discover_skills_finds_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        with_refine.skills.catalog_keep = vec![String::from("read-a-page")];
        let model = Arc::new(MemoryModel::default());
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        // The body is a JSON text, so the test model echoes it as "got: ...".
        // A missing skill echoes the error of the engine instead.
        let write = |name: &str, about: &str| {
            crate::skills::write(&shelf, name, about, "\"Do it well.\"", "mark").unwrap();
        };
        write("read-a-page", "Read one web page.");
        write("triage-inbox", "Sort the inbox by sender.");
        daemon.tick().await.unwrap();
        daemon.handle_request(UID, request("s-1", "hello")).await;
        let prompt = |model: &MemoryModel| {
            let seen = model.seen.lock().unwrap().clone();
            littleguy_models::prefix::split_snapshot(&seen).0.to_owned()
        };
        let first = prompt(&model);
        assert!(
            first.contains("- `read-a-page`: Read one web page."),
            "{first}"
        );
        assert!(first.contains("`discover_skills`"), "{first}");
        assert!(!first.contains("triage-inbox"), "{first}");

        // A new skill that is not core changes no byte before the snapshot.
        write("weekly-report", "Write the report of the week.");
        daemon.tick().await.unwrap();
        daemon
            .handle_request(UID, request("s-2", "hello again"))
            .await;
        assert_eq!(prompt(&model), first);

        // The model finds the new skill, and the engine loads it.
        let found = daemon
            .handle_request(
                UID,
                request("s-3", "use discover_skills {\"query\": \"report\"}"),
            )
            .await;
        assert!(reply_text(&found).contains(r#""name":"weekly-report""#));
        let loaded = daemon
            .handle_request(
                UID,
                request("s-4", "use load_skill {\"name\": \"weekly-report\"}"),
            )
            .await;
        assert_eq!(reply_text(&loaded), "got: Do it well.");

        // Issue #274: a message reads the folder first, so a skill that
        // `discover_skills` shows loads with no tick between.
        write("plan-a-trip", "Plan a trip by train.");
        let at_once = daemon
            .handle_request(
                UID,
                request("s-5", "use load_skill {\"name\": \"plan-a-trip\"}"),
            )
            .await;
        assert_eq!(reply_text(&at_once), "got: Do it well.");
    }

    /// The gate names the skill that fits the message under the clock line,
    /// the model reads it, and the load log counts the name and the load
    /// (ADR `a-gate-picks-the-context`).
    #[cfg(feature = "gate")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_gate_names_a_fitting_skill_and_the_load_log_counts_it() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut gated = config();
        gated.refine = Some(littleguy_core::RefineConfig::default());
        gated.memory.enabled = true;
        gated.gate = Some(
            littleguy_core::Config::parse("owner = \"mark\"\n[gate]\nbackend = \"words\"")
                .unwrap()
                .gate
                .unwrap(),
        );
        let model = Arc::new(MemoryModel::default());
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &gated,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        crate::skills::write(
            &shelf,
            "triage-inbox",
            "Sort the inbox.",
            "\"Oldest first.\"",
            "mark",
        )
        .unwrap();
        crate::skills::write(
            &shelf,
            "weekly-report",
            "Write the report.",
            "\"Short.\"",
            "mark",
        )
        .unwrap();
        daemon.tick().await.unwrap();
        let loaded = daemon
            .handle_request(
                UID,
                request("g-1", "use load_skill {\"name\": \"triage-inbox\"}"),
            )
            .await;
        assert_eq!(reply_text(&loaded), "got: Oldest first.");
        let state = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .unwrap();
        let sent = state
            .transcript
            .iter()
            .find_map(|message| match message.content.first() {
                Some(autumn_harvest_agent::ContentPart::Text(text))
                    if message.role == autumn_harvest_agent::ChatRole::User =>
                {
                    Some(text.clone())
                }
                _ => None,
            })
            .unwrap();
        let mut lines = sent.lines();
        assert!(
            lines.next().unwrap().starts_with("[littleguy clock]"),
            "{sent}"
        );
        let gate_line = lines.next().unwrap();
        assert!(
            gate_line.starts_with(littleguy_core::gate::GATE_MARK),
            "{sent}"
        );
        assert!(gate_line.contains("`triage-inbox`"), "{sent}");
        assert!(!gate_line.contains("weekly-report"), "{sent}");
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let counts = stores.load_stats(0, 10).unwrap();
        assert_eq!(counts.len(), 1);
        assert_eq!(counts[0].name, "triage-inbox");
        assert!(counts[0].fingerprint.starts_with("words/words/"));
        assert_eq!(
            (
                counts[0].routed,
                counts[0].loaded,
                counts[0].routed_and_loaded
            ),
            (1, 1, 1)
        );
        let messages = stores.skill_load_messages("triage-inbox", 0).unwrap();
        assert_eq!(
            messages,
            [MessageId::new("g-1").unwrap()],
            "the log names the message of the op"
        );

        // A message that fits no skill adds no row.
        daemon.handle_request(UID, request("g-2", "hello")).await;
        let counts = stores.load_stats(0, 10).unwrap();
        assert_eq!(counts.len(), 1);
    }

    /// Without `[refine]`, the run has no `load_skill`, so the gate names
    /// no skill.
    #[cfg(feature = "gate")]
    #[tokio::test(flavor = "multi_thread")]
    async fn without_refine_the_gate_names_no_skill() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut gated = config();
        gated.refine = None;
        gated.gate = littleguy_core::Config::parse("owner = \"mark\"\n[gate]\nbackend = \"words\"")
            .unwrap()
            .gate;
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &gated,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        crate::skills::write(&shelf, "triage-inbox", "Sort the inbox.", "\"x\"", "mark").unwrap();
        let inbound = cli_inbound(UID, String::from("n-1"), String::from("triage inbox")).unwrap();
        let routed = daemon.route_gate(&inbound).await;
        assert_eq!(routed.line, None);
        assert!(
            routed
                .scored
                .iter()
                .all(|(piece, _)| piece.kind != littleguy_core::gate::Kind::Skill)
        );
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_waiting_draft_reads_in_full_by_id_and_lists_without_its_body() {
        let dir = tempfile::tempdir().unwrap();
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(dir.path().join("skills"));
        let drafted = daemon
            .handle_request(
                UID,
                request(
                    "r-1",
                    r#"use propose_skill {"name": "weekly-digest", "description": "Write the Friday digest.", "body": "1. Read the week.\n2. Sum it up.", "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["web_fetch"]}], "check": "c", "boundary": "b"}, "scope": "procedure", "null_hypothesis": "I did it by hand.", "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}]}"#,
                ),
            )
            .await;
        let drafted: serde_json::Value =
            serde_json::from_str(reply_text(&drafted).strip_prefix("log: ").unwrap()).unwrap();
        let id = drafted["skill_draft"].as_i64().unwrap();

        // The listing renders, holds the draft, and leaves its body out.
        let listed = daemon
            .handle_request(UID, request("r-2", "use list_plans {}"))
            .await;
        let listed: serde_json::Value =
            serde_json::from_str(reply_text(&listed).strip_prefix("log: ").unwrap()).unwrap();
        let drafts = listed["skill_drafts"].as_array().unwrap();
        assert_eq!(drafts.len(), 1, "the seeded draft is listed");
        assert_eq!(drafts[0]["id"], id);
        assert!(drafts[0].get("body").is_none(), "the listing has no body");

        // list_plans with a draft returns the whole draft.
        let read = daemon
            .handle_request(
                UID,
                request("r-3", &format!(r#"use list_plans {{"draft": {id}}}"#)),
            )
            .await;
        let read: serde_json::Value =
            serde_json::from_str(reply_text(&read).strip_prefix("log: ").unwrap()).unwrap();
        assert_eq!(read["skill_draft"], id);
        assert_eq!(read["name"], "weekly-digest");
        assert_eq!(read["description"], "Write the Friday digest.");
        assert_eq!(read["body"], "1. Read the week.\n2. Sum it up.");

        // An id that does not wait is refused, and the reply says where to look.
        let missing = daemon
            .handle_request(
                UID,
                request("r-4", &format!(r#"use list_plans {{"draft": {}}}"#, id + 1)),
            )
            .await;
        assert!(reply_text(&missing).contains("list_plans with no draft lists the waiting drafts"));

        // A declined draft no longer reads.
        assert!(matches!(
            daemon
                .handle_request(UID, Request::DeclineSkill { draft: id })
                .await,
            Response::Skills { .. }
        ));
        let declined = daemon
            .handle_request(
                UID,
                request("r-5", &format!(r#"use list_plans {{"draft": {id}}}"#)),
            )
            .await;
        assert!(reply_text(&declined).contains(&format!("no skill draft {id} waits")));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drafted_skill_waits_for_its_evals() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        with_refine.skills.catalog = Some(false);
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        crate::skills::write(&shelf, "deploy", "Ship the site.", "1. Build.", "mark").unwrap();
        daemon.tick().await.unwrap();
        let drafted = daemon
            .handle_request(
                UID,
                request(
                    "s-1",
                    r#"use propose_skill {"name": "weekly-digest", "description": "Write the Friday digest.", "body": "1. Read the week.", "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["web_fetch"]}], "check": "c", "boundary": "b"}, "scope": "procedure", "null_hypothesis": "I did it by hand.", "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}]}"#,
                ),
            )
            .await;
        assert!(reply_text(&drafted).starts_with("log: "));
        let Response::Skills { drafts, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no skills");
        };
        // The draft still measures, so a plain accept waits for its evals
        // (ADR `a-skill-proves-its-gain`).
        let measuring = drafts[0].evals.as_ref().map(|run| run.state.clone());
        assert_eq!(measuring.as_deref(), Some("queued"));
        assert_eq!(drafts[0].null_hypothesis, "I did it by hand.");
        let accept = |anyway| Request::AcceptSkill {
            draft: drafts[0].id,
            anyway,
            clear_flags: Vec::new(),
        };
        assert!(matches!(
            daemon.handle_request(UID, accept(false)).await,
            Response::Error { message } if message.contains("still run") && message.contains("anyway")
        ));
        // Accepted anyway, the skill keeps its evals for a re-run.
        let Response::Skills { kept_evals, .. } = daemon.handle_request(UID, accept(true)).await
        else {
            panic!("the accept failed");
        };
        assert_eq!(kept_evals, ["weekly-digest"]);
        // A draft that is gone runs no evals again.
        assert!(matches!(
            daemon
                .handle_request(
                    UID,
                    Request::RerunDraftEvals {
                        draft: drafts[0].id,
                        reason: String::from("owner"),
                    },
                )
                .await,
            Response::Error { message } if message.contains("not a waiting draft")
        ));
        // A retired skill forgets its evals, so it is never measured again.
        let Response::Skills { kept_evals, .. } = daemon
            .handle_request(
                UID,
                Request::RetireSkill {
                    name: String::from("weekly-digest"),
                },
            )
            .await
        else {
            panic!("the retire failed");
        };
        assert_eq!(kept_evals, Vec::<String>::new());
        // A re-run of a skill that keeps no evals is refused by name.
        assert!(matches!(
            daemon
                .handle_request(
                    UID,
                    Request::RerunSkillEvals {
                        skill: Some(String::from("deploy")),
                        reason: String::from("owner"),
                    },
                )
                .await,
            Response::Error { message } if message.contains("keeps no evals")
        ));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn skills_from_the_folder_and_from_littleguy_reach_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        // The test reads each skill in the listing, so the skill catalog
        // is off (ADR `skills-behind-a-catalog`).
        with_refine.skills.catalog = Some(false);
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());

        // The owner writes a SKILL.md by hand. The next tick puts it in the
        // prompt.
        crate::skills::write(&shelf, "deploy", "Ship the site.", "1. Build.", "mark").unwrap();
        daemon.tick().await.unwrap();
        let recall = daemon.handle_request(UID, request("s-1", "recall")).await;
        assert!(reply_text(&recall).contains("`deploy`: Ship the site."));

        // littleguy drafts a skill. It waits; it is not in the prompt.
        let drafted = daemon
            .handle_request(
                UID,
                request(
                    "s-2",
                    r#"use propose_skill {"name": "weekly-digest", "description": "Write the Friday digest.", "body": "1. Read the week.", "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["web_fetch"]}], "check": "c", "boundary": "b"}, "scope": "procedure", "null_hypothesis": "I did it by hand.", "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}]}"#,
                ),
            )
            .await;
        assert!(reply_text(&drafted).starts_with("log: "));
        let Response::Skills { drafts, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no skills");
        };
        assert_eq!(drafts.len(), 1);
        assert!(!drafts[0].revises);
        // Only the owner decides.
        assert!(matches!(
            daemon
                .handle_request(
                    UID + 1,
                    Request::AcceptSkill {
                        draft: drafts[0].id,
                        anyway: true,
                        clear_flags: Vec::new(),
                    },
                )
                .await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));

        // The owner accepts anyway, before its evals end: a SKILL.md by
        // littleguy, live at once.
        let Response::Skills { skills, drafts, .. } = daemon
            .handle_request(
                UID,
                Request::AcceptSkill {
                    draft: drafts[0].id,
                    anyway: true,
                    clear_flags: Vec::new(),
                },
            )
            .await
        else {
            panic!("the accept failed");
        };
        assert_eq!(drafts, []);
        let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        assert_eq!(names, ["deploy", "weekly-digest"]);
        let file = std::fs::read_to_string(shelf.join("weekly-digest").join("SKILL.md")).unwrap();
        assert!(file.contains("author: littleguy"));
        let recall = daemon.handle_request(UID, request("s-3", "recall")).await;
        assert!(reply_text(&recall).contains("`weekly-digest`: Write the Friday digest."));

        // Retiring keeps the file and takes the skill out of the prompt.
        daemon
            .handle_request(
                UID,
                Request::RetireSkill {
                    name: String::from("deploy"),
                },
            )
            .await;
        assert!(shelf.join(crate::skills::RETIRED).is_dir());
        let recall = daemon.handle_request(UID, request("s-4", "recall")).await;
        assert!(!reply_text(&recall).contains("`deploy`"));
        assert!(matches!(
            daemon
                .handle_request(UID, Request::DeclineSkill { draft: 1 })
                .await,
            Response::Error { .. }
        ));
    }

    /// Keeps the vet `verdict` of the queued text `queued`, as a pass
    /// would.
    #[cfg(feature = "skills")]
    fn finish_vet(
        stores: &littleguy_stores::SqliteStores,
        queued: &littleguy_stores::skill_vets::QueuedVet,
        verdict: &str,
    ) {
        let digest = crate::skill_vet::Subject {
            declared_use: queued.declared_use.clone(),
            text: queued.text.clone(),
        }
        .digest();
        stores
            .finish_queued_vet(
                queued.id,
                &littleguy_stores::skill_vets::NewVet {
                    subject: &queued.subject,
                    name: &queued.name,
                    draft: None,
                    digest: &digest,
                    verdict,
                    ops: "[]",
                    note: None,
                    prompt: crate::skill_vet::PROMPT,
                    model: "m",
                    usage: None,
                    at_ms: 1,
                },
            )
            .unwrap();
    }

    /// ADR 0067: the owner adds a skill through the socket. It is live at
    /// once, a name that a skill has needs `replace`, and only the owner
    /// may.
    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_adds_a_skill_that_reaches_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        let mut with_refine = config();
        with_refine.refine = Some(littleguy_core::RefineConfig::default());
        // The test reads each skill in the listing, so the skill catalog
        // is off (ADR `skills-behind-a-catalog`).
        with_refine.skills.catalog = Some(false);
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &with_refine,
            Arc::new(MemoryModel::default()),
            UID,
            false,
        )
        .unwrap()
        .with_skills_dir(shelf.clone());
        let add = |body: &str, replace: bool| Request::AddSkill {
            name: String::from("deploy"),
            description: String::from("Ship the site."),
            body: body.to_owned(),
            replace,
        };

        assert!(matches!(
            daemon.handle_request(UID + 1, add("1. Build.", false)).await,
            Response::Error { message } if message == "only the owner of the daemon may do that"
        ));
        // A web form sends CRLF line ends and stray space.
        let Response::Skills { skills, .. } = daemon
            .handle_request(UID, add("\r\n1. Build.\r\n2. Test.\r\n  ", false))
            .await
        else {
            panic!("the add failed");
        };
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].author.as_deref(), Some("owner"));
        assert_eq!(skills[0].body, "1. Build.\n2. Test.");
        // The add waits for its vet, which never refuses it (ADR
        // `a-skill-is-vetted-for-its-use`).
        let queued = daemon
            .kit
            .stores
            .as_ref()
            .and_then(|stores| stores.next_queued_vet().unwrap())
            .expect("the add is queued for its vet");
        assert_eq!(
            (queued.subject.as_str(), queued.name.as_str()),
            ("skill", "deploy")
        );
        assert!(queued.text.ends_with("1. Build.\n2. Test."));
        // The vet of the queued text is the vet of the listed skill.
        finish_vet(daemon.kit.stores.as_ref().unwrap(), &queued, "flag");
        let Response::Skills { skills, .. } = daemon.handle_request(UID, Request::Skills).await
        else {
            panic!("no listing");
        };
        assert_eq!(
            skills[0].vet.as_ref().map(|vet| vet.verdict.as_str()),
            Some("flag"),
            "the listing finds the vet of the normalized text"
        );
        // The add syncs the overlay, so no tick is needed.
        let recall = daemon.handle_request(UID, request("a-1", "recall")).await;
        assert!(reply_text(&recall).contains("`deploy`: Ship the site."));

        // The same name again is refused, and changes nothing.
        assert!(matches!(
            daemon.handle_request(UID, add("2. Push.", false)).await,
            Response::Error { message } if message.contains("send replace")
        ));
        assert!(!shelf.join(crate::skills::RETIRED).exists());

        // With replace, the old file goes to the retired folder.
        let Response::Skills { skills, .. } =
            daemon.handle_request(UID, add("2. Push.", true)).await
        else {
            panic!("the replace failed");
        };
        assert_eq!(skills[0].body, "2. Push.");
        assert!(shelf.join(crate::skills::RETIRED).is_dir());

        // A name that the engine refuses never reaches the folder.
        let bad = Request::AddSkill {
            name: String::from("../escape"),
            description: String::from("No."),
            body: String::new(),
            replace: false,
        };
        assert!(matches!(
            daemon.handle_request(UID, bad).await,
            Response::Error { message } if message.contains("the name must hold")
        ));
        assert!(!dir.path().join("escape").exists());
    }

    #[cfg(not(feature = "skills"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_build_without_skills_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
        assert!(matches!(
            daemon.handle_request(UID, Request::Skills).await,
            Response::Off { message } if message.contains("`skills` feature")
        ));
        assert!(matches!(
            daemon
                .handle_request(UID, Request::RetireSkill { name: String::from("x") })
                .await,
            Response::Error { message } if message.contains("`skills` feature")
        ));
    }

    #[cfg(feature = "skills")]
    #[tokio::test(flavor = "multi_thread")]
    async fn skills_are_off_without_the_refine_loop() {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()))
            .with_skills_dir(dir.path().join("skills"));
        assert!(matches!(
            daemon.handle_request(UID, Request::Skills).await,
            Response::Off { message } if message.contains("refine")
        ));
        assert!(matches!(
            daemon
                .handle_request(
                    UID,
                    Request::AcceptSkill {
                        draft: 1,
                        anyway: false,
                        clear_flags: Vec::new(),
                    },
                )
                .await,
            Response::Error { message } if message.contains("refine")
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_memory_blocks_take_their_size_from_the_config_and_a_reload() {
        use autumn_harvest_agent::memory::{MemoryScope, MemoryStore};
        /// The size of each block of `scope`, in order.
        async fn sizes(stores: &SqliteStores, scope: &MemoryScope) -> Vec<usize> {
            MemoryStore::load(stores, scope)
                .await
                .unwrap()
                .into_iter()
                .map(|block| block.limit_chars)
                .collect()
        }
        let dir = tempfile::tempdir().unwrap();
        let mut sized = config();
        sized.memory.memory_chars = 9_000;
        sized.memory.user_chars = 3_000;
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &sized,
            Arc::new(OfflineModel::new()),
            UID,
            false,
        )
        .unwrap();
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let scope = MemoryScope::new("agent:test");
        assert_eq!(sizes(&stores, &scope).await, [9_000, 3_000]);
        let mut bigger = sized;
        bigger.memory.memory_chars = 30_000;
        daemon.reload(bigger).unwrap();
        assert_eq!(sizes(&stores, &scope).await, [30_000, 3_000]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn files_off_gives_no_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let mut config = config();
        config.tools.files = false;
        let mut daemon =
            Daemon::open(&db, &config, Arc::new(MemoryModel::default()), UID, false).unwrap();
        // The model calls tools that the assistant does not have, so
        // nothing is kept.
        daemon
            .handle_request(UID, request("w-1", "save notes/tea.md green"))
            .await;
        let shown = daemon
            .handle_request(UID, request("w-2", "show notes/tea.md"))
            .await;
        assert_ne!(reply_text(&shown), "green");
        assert!(!crate::tools::workspace_for(&db).exists());
    }

    #[cfg(feature = "api")]
    mod api;
    #[cfg(all(
        feature = "batch",
        feature = "heartbeat",
        any(feature = "discord", feature = "sandbox", feature = "clock")
    ))]
    mod batch;
    mod busy;
    #[cfg(feature = "catalog")]
    mod catalog;
    #[cfg(feature = "claude")]
    mod claude;
    #[cfg(all(
        feature = "memory-cleanup",
        any(feature = "discord", feature = "sandbox")
    ))]
    mod cleanup;
    #[cfg(feature = "clock")]
    mod clock;
    mod colleague;
    #[cfg(feature = "compaction")]
    mod compaction;
    #[cfg(all(feature = "acp", feature = "clock"))]
    mod editor;
    #[cfg(feature = "mcp")]
    mod flow;
    #[cfg(feature = "google")]
    mod google;
    #[cfg(all(feature = "api", feature = "google", feature = "heartbeat"))]
    mod grants;
    #[cfg(all(feature = "heartbeat-chat", feature = "discord"))]
    mod heartbeat_chat;
    #[cfg(feature = "held-memory")]
    mod held;
    mod held_ticks;
    #[cfg(any(feature = "discord", feature = "sandbox"))]
    mod idle;
    // The test backend lives with the scripts, and the wake with the
    // follow-ups.
    #[cfg(feature = "house-rules")]
    mod house_rules;
    #[cfg(all(feature = "jobs", feature = "scripts", feature = "followups"))]
    mod jobs;
    mod lost_files;
    #[cfg(feature = "mutants")]
    mod mutants;
    mod one_shot;
    #[cfg(feature = "openai")]
    mod openrouter;
    #[cfg(feature = "patches")]
    mod patches;
    #[cfg(unix)]
    mod private_files;
    mod prompt_lint;
    #[cfg(feature = "reflection")]
    mod reflections;
    #[cfg(feature = "camel")]
    mod replies;
    mod reruns;
    #[cfg(feature = "research")]
    mod research;
    #[cfg(feature = "reversibility")]
    mod reversibility;
    #[cfg(feature = "discord")]
    mod right_person;
    #[cfg(feature = "camel-san-mateo")]
    mod routes;
    #[cfg(feature = "sandbox")]
    mod sandboxed;
    #[cfg(feature = "scripts")]
    mod scripts;
    #[cfg(feature = "skills")]
    mod skill_evals;
    mod stack;
    #[cfg(all(feature = "heartbeat", feature = "clock", feature = "sandbox"))]
    mod stops;
    #[cfg(feature = "slack")]
    mod stranger_replies;
    #[cfg(feature = "subthreads")]
    mod subthreads;
    #[cfg(all(
        feature = "patches",
        feature = "plans",
        feature = "scripts",
        feature = "skills"
    ))]
    mod tab_counts;
    #[cfg(feature = "skills")]
    mod task_skills;
    #[cfg(all(
        feature = "tick-model",
        feature = "heartbeat",
        any(feature = "discord", feature = "sandbox")
    ))]
    mod tick_model;
    #[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
    mod ticks;
    #[cfg(all(feature = "reversibility", feature = "notes"))]
    mod undo;
    mod window;
}
