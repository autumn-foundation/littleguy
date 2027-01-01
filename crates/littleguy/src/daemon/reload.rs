//! A reload of `lg.toml` while the daemon runs (ADR 0018).
//!
//! The daemon keeps the parts of its start that no config holds: the
//! model, the sandbox runtime, the MCP tools and the open stores. A reload
//! builds the assistant again from those parts and the new config, then
//! puts the new harness in the runtime. The runtime replaces each workflow
//! and activity by its name, so the next op runs on the new harness. A
//! reload runs between two jobs of the job loop, so no op is in flight.
//!
//! The pure kernel `littleguy_core::reload::merge` decides which sections
//! apply now and which wait for a restart.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use autumn_harvest_agent::{AgentHarness, AgentModel, LiveSink, sqlite};
use jiff::Timestamp;
use littleguy_channels::Service;
use littleguy_core::reload::{Merge, merge, profile_changes};
use littleguy_core::{Config, SenderId};
use littleguy_stores::SqliteStores;

use super::{Daemon, harness, routing, warn_unreachable};
use crate::brief::BriefDelivery;
use crate::chats::Chats;
use crate::protocol::{HeldSections, Response};
#[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
use crate::wake::Due;
use crate::wake::Wake;

/// What a reload needs that the config does not hold, and the config that
/// runs.
pub(super) struct Kit {
    /// The mirror of the catalog tools. It keeps the reconciles of the
    /// loads in order (ADR `catalogs-search-by-meaning`).
    #[cfg(all(feature = "catalog", feature = "aletheia"))]
    pub(super) tool_mirror: crate::mirror::ToolMirror,
    /// The database path of the owner. Its folder holds the other files of
    /// the owner, such as `memory.db` and the workspace.
    pub(super) db: PathBuf,
    /// The runtime database: `db`, or the durable runtime file
    /// (ADR 0048).
    pub(super) runtime: PathBuf,
    /// The model of the assistant.
    pub(super) model: Arc<dyn AgentModel>,
    /// The batch parts of the unattended calls (ADR
    /// `unhurried-turns-go-by-batch`).
    pub(super) batching: crate::batch::Batching,
    /// The model of the reviewer of `approve = "auto"` (ADR 0037).
    #[cfg(feature = "auto-approve")]
    pub(super) reviewer: Arc<dyn AgentModel>,
    /// The model of the council (ADR 0057).
    #[cfg(feature = "council")]
    pub(super) council_model: Arc<dyn AgentModel>,
    /// The model of the support judge of research findings (ADR
    /// `a-finding-quotes-its-source`).
    #[cfg(all(feature = "research", feature = "aletheia"))]
    pub(super) judge: Arc<dyn AgentModel>,
    /// The model of the vet of skill drafts (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[cfg(feature = "skills")]
    pub(super) vet: Arc<dyn AgentModel>,
    /// The model that writes task skills (ADR
    /// `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    pub(super) writer_model: Arc<dyn AgentModel>,
    /// The writer of task skills, with `[skills] mode = "metaskill"`. Each
    /// assembly sets it.
    #[cfg(feature = "skills")]
    pub(super) task_writer: Option<crate::task_skill::Writer>,
    /// The block of the task skill of the message that the daemon sends
    /// next, under the gate line. The send takes it.
    #[cfg(feature = "skills")]
    pub(super) task_block: Option<String>,
    /// Whether each message op gets a task skill, with no gate to ask. The
    /// trials of an edit of the metaskill set it, so each trial writes its
    /// own task skill (ADR `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    pub(super) task_always: bool,
    /// The task skills of the message op that runs now. The op settles
    /// them when it ends.
    #[cfg(feature = "skills")]
    pub(super) task_op: Option<super::task_skills::TaskOp>,
    /// The runtime of the `run_code` tool, started at start.
    pub(super) sandbox: Option<crate::sandbox::Runtime>,
    /// The host toolchains of `[sandbox]` at start. A reload compares
    /// them with the host now (issue #268).
    pub(super) toolchains: crate::sandbox::ToolchainWatch,
    /// The tools of the MCP servers, started at start.
    pub(super) mcp: Vec<Arc<dyn autumn_harvest_agent::Tool>>,
    /// The Google API of the owner.
    #[cfg(feature = "google")]
    pub(super) google: Option<Arc<dyn littleguy_tools::google::GoogleApi>>,
    /// The API of the providers.
    #[cfg(feature = "api")]
    pub(super) api: Option<crate::tools::ApiLink>,
    /// The connected accounts of the owner, for the git calls of
    /// `[projects]`.
    #[cfg(feature = "projects")]
    pub(super) accounts: Option<Arc<dyn crate::projects::login::Accounts>>,
    /// What the camel routes share with the tools (ADR 0055). The camel
    /// routes fill its calls.
    #[cfg(feature = "camel")]
    pub(super) camel: crate::camel::Links,
    /// The patches of `[patches]`, rebuilt at each assembly (ADR 0042).
    #[cfg(feature = "patches")]
    pub(super) patches: Option<Arc<crate::patches::Patches>>,
    /// `$HOME`. A reload expands `~` in a folder of the config to it (ADR
    /// `folders-the-config-names`).
    pub(super) home: Option<PathBuf>,
    /// The folder of the config file, where a relative `[projects] dir`
    /// starts (ADR `coding-in-a-project`).
    #[cfg(feature = "projects")]
    pub(super) projects_base: Option<PathBuf>,
    /// The folder of the checkouts that the project tools read, set at
    /// each assembly and when the daemon learns its config folder.
    #[cfg(feature = "projects")]
    pub(super) projects_dir: crate::projects::Dir,
    /// The project tools of the last assembly. The owner requests of the
    /// mutant gate read them.
    #[cfg(feature = "mutants")]
    pub(super) projects: Option<Arc<crate::projects::Projects>>,
    /// The project tools of the last assembly, when a project has a
    /// project Sprite. The guard gives them `run_code` with `project`.
    #[cfg(feature = "project-sprite")]
    pub(super) sprite_projects: Option<Arc<crate::projects::Projects>>,
    /// The project tools of the last assembly, for the code that runs in a
    /// checkout on this machine.
    #[cfg(all(feature = "projects", feature = "sandbox"))]
    pub(super) local_projects: Option<Arc<crate::projects::Projects>>,
    /// The link to the mutant runner (ADR `a-test-proves-its-kills`).
    #[cfg(feature = "mutants")]
    pub(super) mutants: crate::mutants::Link,
    /// The sandbox of the saved scripts, started at start (ADR 0046).
    #[cfg(feature = "scripts")]
    pub(super) scripts_runtime: Option<std::sync::Arc<autumn_harvest::sandbox::SandboxRuntime>>,
    /// The saved scripts of `[scripts]`, rebuilt at each assembly.
    #[cfg(feature = "scripts")]
    pub(super) scripts: Option<Arc<crate::scripts::Scripts>>,
    /// The scripts folder that the script tools read, set at each assembly.
    #[cfg(feature = "scripts")]
    pub(super) scripts_dir: crate::scripts::Dir,
    /// The scripts folder of a config with no `[scripts] dir`.
    #[cfg(feature = "scripts")]
    pub(super) scripts_default: Option<PathBuf>,
    /// The sandbox of the background jobs, started at start (ADR
    /// `background-jobs`).
    #[cfg(feature = "jobs")]
    pub(super) jobs_runtime: Option<std::sync::Arc<autumn_harvest::sandbox::SandboxRuntime>>,
    /// The background jobs. The registry is built once and outlives each
    /// reload, so a reload never loses a running job.
    #[cfg(feature = "jobs")]
    pub(super) jobs: Option<Arc<crate::jobs::Jobs>>,
    /// The durable tenant database, which holds the stores.
    pub(super) tenant: Option<PathBuf>,
    /// The secrets by variable name, opened at start (ADR 0040).
    pub(super) keys: Arc<crate::house_keys::HouseKeys>,
    /// The chat services that take messages.
    pub(super) services: Vec<Service>,
    /// The memory store, once a part needs it. It opens once.
    pub(super) stores: Option<Arc<SqliteStores>>,
    /// The AletheiaDB store of the memory blocks and the episode log,
    /// opened at start (ADR 0047). It replaces `stores` for those two.
    #[cfg(feature = "aletheia")]
    pub(super) aletheia: Option<Arc<littleguy_stores::aletheia::AletheiaStores>>,
    /// Why the AletheiaDB store did not open at start. The memory then
    /// stays off until a restart opens it, so no write goes to `memory.db`
    /// in its place (ADR `a-memory-that-does-not-open`).
    #[cfg(feature = "aletheia")]
    pub(super) memory_down: Option<String>,
    /// The config that runs.
    pub(super) config: Config,
    /// The window of the main model, found at start (ADR
    /// `the-window-of-the-model-bounds-the-op`). `[model]` applies at the
    /// next start, so it never changes in a process.
    pub(super) window: Option<crate::window::Window>,
    /// The config file that a reload reads. `None` refuses a reload.
    pub(super) file: Option<PathBuf>,
    /// The owner when the config file names none: `$USER` at start.
    pub(super) default_owner: Option<String>,
    /// The config folder, when it is not the folder of `file`. For the text
    /// of `LG_CONFIG_TOML`, it is the data folder (issue #163). A reload
    /// and the build sweep read it.
    pub(super) folder: Option<PathBuf>,
    /// How often the daemon looks at the config file.
    pub(super) watch_every: Duration,
    /// The readers of live answers. Every harness sends its text there.
    pub(super) live: Arc<super::live::Live>,
    /// Stops each write of a workspace file while the files of another
    /// database there have no copy.
    pub(super) workspace_hold: Arc<crate::workspace_blobs::Hold>,
    /// The kind of the armed wake. The delivery of the assistant reads it.
    pub(super) armed_kind: Arc<crate::wake::ArmedKind>,
    /// What the wake tools share with the daemon.
    #[cfg(feature = "followups")]
    pub(super) wake_links: crate::plans::WakeLinks,
    /// The time of the wake that the engine timer runs next, for the
    /// precheck of a follow-up.
    #[cfg(feature = "followups")]
    pub(super) tick_time: Arc<crate::wake::TickTime>,
    /// What the precheck decided for the last heartbeat or follow-up, for
    /// the tick log.
    #[cfg(any(feature = "heartbeat", feature = "followups"))]
    pub(super) verdict: Arc<crate::wake::Verdict>,
    /// The pass whose reflection may still run. It lives across reloads.
    #[cfg(feature = "reflection")]
    pub(super) pending_pass: Arc<crate::wake::PendingPass>,
    /// The skills folder that the skill tools read, set at each sync.
    #[cfg(feature = "skills")]
    pub(super) skills_dir: crate::plans::SkillsDir,
    /// The tools of the assistant that only read. An op with another call
    /// gives no session case (ADR `skill-cases-come-from-real-work`).
    #[cfg(feature = "session-cases")]
    pub(super) read_tools: std::collections::BTreeSet<String>,
    /// The context gate of `[gate]`, built at each assembly (ADR
    /// `a-gate-picks-the-context`). `None` asks nothing.
    #[cfg(feature = "gate")]
    pub(super) gate: Option<Arc<dyn littleguy_core::gate::Gate>>,
    /// The name and the summary of each catalog tool, set at each
    /// assembly. The gate asks about each one.
    #[cfg(feature = "gate")]
    pub(super) gate_tools: Vec<(String, String)>,
    /// The routing fingerprint of the last op. A change starts a new
    /// measure of the load rate.
    #[cfg(feature = "gate")]
    pub(super) gate_print: Option<String>,
    /// The gate of the work of a tick (ADR `a-tick-asks-the-gate-too`).
    #[cfg(feature = "gate")]
    pub(super) work_gate: Arc<crate::gate::work::WorkGate>,
    /// The gate line of the message that the daemon sends next. The send
    /// takes it.
    #[cfg(feature = "gate")]
    pub(super) gate_line: Option<String>,
    /// The routing, the id and the words of the message op that waits for a
    /// decision. `resume` records its loads once the op ends. A restart
    /// loses it, so such an op has no rows.
    #[cfg(feature = "gate")]
    pub(super) gate_waiting: Option<(crate::gate::Routed, littleguy_core::MessageId, String)>,
    /// Whether the conversation holds untrusted input, for `approve =
    /// "untrusted"`. It lives across reloads (ADR 0033).
    pub(super) untrusted: Arc<crate::guard::Untrusted>,
    /// The place of this daemon as a side thread. The main chat has none
    /// (ADR `a-littleguy-has-side-threads`).
    #[cfg(feature = "subthreads")]
    pub(super) seat: Option<crate::subthreads::Seat>,
    /// Who holds the checkout of each project: the main chat and its side
    /// threads share it.
    #[cfg(all(feature = "subthreads", feature = "projects"))]
    pub(super) holds: Arc<crate::subthreads::holds::Holds>,
    /// The durable copies of the runtime files of the threads.
    #[cfg(feature = "subthreads")]
    pub(super) thread_files: Option<Arc<dyn crate::subthreads::Files>>,
    /// Builds the model that a side thread asks for.
    #[cfg(feature = "subthreads")]
    pub(super) thread_models: Option<Arc<dyn crate::subthreads::Models>>,
    /// The way of the tools of the main chat to its side threads. `None`
    /// in a daemon that runs none, such as that of a side thread.
    #[cfg(feature = "subthreads")]
    pub(super) thread_host: Option<super::subthreads::HostLink>,
    /// The tools of the last assembly, as the harness got them. A test
    /// reads what each one declares (issue #474).
    #[cfg(test)]
    pub(super) tools: Vec<Arc<dyn autumn_harvest_agent::Tool>>,
    /// Who watches each run: the camel runs that may only read (ADR 0054),
    /// and the runs of the ops of a person (ADR
    /// `a-tick-writes-its-workspace`). It lives across reloads.
    pub(super) presence: crate::ticks::Presence,
    /// The boot of this process. The daemon captures it once at its start,
    /// so a reload keeps it.
    #[cfg(feature = "self-debug")]
    pub(super) boot: crate::config_view::Boot,
}

/// Whether `config` offers `discover_skills`. Skills reach the assistant
/// only through the refine overlay, so the skill catalog needs a
/// `[refine]` section (ADR `skills-behind-a-catalog`).
#[cfg(feature = "skill-catalog")]
fn skill_catalog_on(config: &Config) -> bool {
    config.skills.catalog_on() && config.refine.is_some()
}

/// The parts of the daemon that a config shapes.
pub(super) struct Assembled {
    pub(super) harness: AgentHarness,
    pub(super) wake: Option<Wake>,
    pub(super) approvals: Option<Arc<SqliteStores>>,
    pub(super) approver: Option<SenderId>,
    #[cfg(feature = "refine")]
    pub(super) refine: Option<Arc<crate::refine::Refine>>,
}

/// Whether `run_log` opens the memory store: for the tick log and the
/// fetch counts with memory or plans on, and for the verdicts of projects
/// (ADR `no-change-is-a-pass`), which keep them even with both off.
#[cfg(feature = "self-debug")]
const fn run_log_opens_store(config: &Config) -> bool {
    config.memory.enabled || config.tools.plans || config.projects.is_some()
}

impl Kit {
    /// Whether this daemon runs a side thread.
    #[cfg(feature = "subthreads")]
    pub(super) const fn is_seated(&self) -> bool {
        self.seat.is_some()
    }

    /// A build without side threads runs none.
    #[cfg(not(feature = "subthreads"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with side threads reads the seat"
    )]
    pub(super) const fn is_seated(&self) -> bool {
        false
    }

    /// Makes the extras of the daemon of a side thread: the parts that `lg
    /// serve` started once, which each thread shares (ADR
    /// `a-littleguy-has-side-threads`). The batch model and the tick model
    /// serve unattended calls, and a thread has none.
    #[cfg(feature = "subthreads")]
    pub(super) fn extras_beside(&self) -> Box<dyn Fn() -> super::Extras + Send + Sync> {
        #[cfg(feature = "sandbox")]
        let sandbox = self.sandbox.clone();
        #[cfg(feature = "scripts")]
        let scripts = self.scripts_runtime.clone();
        #[cfg(feature = "jobs")]
        let jobs = self.jobs_runtime.clone();
        let mcp = self.mcp.clone();
        #[cfg(feature = "google")]
        let google = self.google.clone();
        #[cfg(feature = "api")]
        let api = self.api.clone();
        #[cfg(feature = "projects")]
        let accounts = self.accounts.clone();
        #[cfg(feature = "camel")]
        let camel = self.camel.clone();
        let tenant = self.tenant.clone();
        #[cfg(feature = "auto-approve")]
        let reviewer = Arc::clone(&self.reviewer);
        #[cfg(all(feature = "research", feature = "aletheia"))]
        let judge = Arc::clone(&self.judge);
        #[cfg(feature = "skills")]
        let vet = Arc::clone(&self.vet);
        #[cfg(feature = "skills")]
        let writer = Arc::clone(&self.writer_model);
        let keys = Arc::clone(&self.keys);
        let window = self.window;
        #[cfg(feature = "aletheia")]
        let aletheia = self.aletheia.clone();
        #[cfg(feature = "aletheia")]
        let memory_down = self.memory_down.clone();
        Box::new(move || super::Extras {
            #[cfg(feature = "sandbox")]
            sandbox: sandbox.clone(),
            #[cfg(feature = "scripts")]
            scripts: scripts.clone(),
            #[cfg(feature = "jobs")]
            jobs: jobs.clone(),
            mcp: mcp.clone(),
            #[cfg(feature = "google")]
            google: google.clone(),
            #[cfg(feature = "api")]
            api: api.clone(),
            #[cfg(feature = "projects")]
            accounts: accounts.clone(),
            #[cfg(feature = "camel")]
            camel: camel.clone(),
            tenant: tenant.clone(),
            #[cfg(feature = "auto-approve")]
            reviewer: Some(Arc::clone(&reviewer)),
            #[cfg(all(feature = "research", feature = "aletheia"))]
            judge: Some(Arc::clone(&judge)),
            #[cfg(feature = "skills")]
            vet: Some(Arc::clone(&vet)),
            #[cfg(feature = "skills")]
            writer: Some(Arc::clone(&writer)),
            keys: Arc::clone(&keys),
            window,
            #[cfg(feature = "aletheia")]
            aletheia: aletheia.clone(),
            #[cfg(feature = "aletheia")]
            memory_down: memory_down.clone(),
            ..super::Extras::default()
        })
    }

    /// The database path that the overlays live beside: a side thread
    /// reads those of the main chat.
    #[cfg(feature = "refine")]
    fn overlay_db(&self) -> &Path {
        #[cfg(feature = "subthreads")]
        if let Some(seat) = &self.seat {
            return &seat.home_db;
        }
        &self.db
    }

    /// The number that names this conversation in the subthread kernel.
    #[cfg(all(feature = "subthreads", feature = "projects"))]
    pub(super) fn seat_number(&self) -> u64 {
        self.seat
            .as_ref()
            .map_or(littleguy_core::subthread::MAIN_SEAT, |seat| seat.id.seat())
    }

    /// The search of the owner's `recall` request (ADR 0061): the store
    /// and the refresh of the tool. `None` while memory is off, or before
    /// the memory store opens.
    #[cfg(feature = "aletheia")]
    pub(super) fn recaller(&self) -> Option<crate::recall::Recaller> {
        let aletheia = self
            .aletheia
            .as_ref()
            .filter(|_| self.config.memory.enabled)?;
        #[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
        let refresh = self.stores.as_ref().map(|stores| {
            let mirror =
                crate::mirror::KnowledgeMirror::new(aletheia, stores, self.config.owner.as_str());
            #[cfg(feature = "skills")]
            let mirror = mirror.with_skills(&self.skills_dir);
            Arc::new(mirror) as Arc<dyn crate::mirror::Refresh>
        });
        #[cfg(not(any(feature = "plans", feature = "skills", feature = "scripts")))]
        let refresh = None;
        Some(
            crate::recall::Recaller::new(aletheia, self.config.owner.as_str(), refresh)
                .with_filter(self.recall_filter(&self.config)),
        )
    }

    /// The filter of each recall (ADR `recall-drops-what-does-not-fit`):
    /// the floor of `[memory]` and the gate of `[gate]` when it picks
    /// `recall` hits. Each gated hit writes a `gate_log` row.
    #[cfg(feature = "aletheia")]
    pub(super) fn recall_filter(&self, config: &Config) -> crate::recall::Filter {
        #[cfg(feature = "gate")]
        let gate = config.gate.as_ref().and_then(|gate| {
            crate::gate::build(gate, |name| self.keys.get(name)).map(|built| (built, gate.clone()))
        });
        #[cfg(not(feature = "gate"))]
        let gate = None;
        crate::recall::Filter::new(config.memory.recall_floor, gate).logged(self.stores.clone())
    }

    /// `merge`, with [`crate::sandbox::NEW_TOOLCHAIN`] when the host now
    /// gives a different toolchain from the one at start. The sandbox
    /// keeps the toolchains of the start (ADR 0018), so the owner must
    /// restart (issue #268).
    fn with_new_toolchain(&self, mut merge: Merge) -> Merge {
        if self.toolchains.changed() {
            merge.restart_in("sandbox", crate::sandbox::NEW_TOOLCHAIN);
        }
        merge
    }

    #[cfg(feature = "aletheia")]
    fn configure_capture(&self, record: &SqliteStores) {
        if !self.is_seated() {
            let owner = self.config.owner.as_str();
            let enabled = self.config.memory.enabled
                && (self.aletheia.is_some() || self.memory_down.is_some());
            record.set_mirror_scopes(enabled.then(|| {
                (
                    crate::mirror::plans_scope(owner),
                    crate::mirror::skills_scope(owner),
                )
            }));
        }
    }

    /// The memory store. It opens at the first call.
    pub(super) fn stores(&mut self) -> Result<Arc<SqliteStores>> {
        if let Some(stores) = &self.stores {
            return Ok(Arc::clone(stores));
        }
        let stores = crate::memory::open(&self.db, self.tenant.as_deref())?;
        #[cfg(feature = "aletheia")]
        self.configure_capture(&stores);
        self.stores = Some(Arc::clone(&stores));
        Ok(stores)
    }

    /// Every tool of the assistant, and which of them always wait.
    fn assistant_tools(
        &mut self,
        config: &Config,
    ) -> Result<(crate::tools::Tools, crate::guard::Always)> {
        let (outside, always) = self.integration_tools(config);
        // `web_fetch` reports each page to the fetch log of the memory
        // store (ADR 0063). A daemon with memory off opens no memory file
        // for it.
        #[cfg(feature = "self-debug")]
        let fetch_log = if config.tools.runs && config.tools.web_fetch && config.memory.enabled {
            Some(Arc::new(crate::runlog::StoredFetches::new(&self.stores()?))
                as Arc<dyn littleguy_tools::FetchLog>)
        } else {
            None
        };
        #[cfg(not(feature = "self-debug"))]
        let fetch_log = None;
        let tools = crate::tools::Tools::new(
            &config.tools,
            &self.db,
            crate::tools::search_key(&self.keys).as_deref(),
            fetch_log,
        )
        .workspace_codecs(self.keys.workspace_codecs())
        .workspace_hold(Arc::clone(&self.workspace_hold))
        .with(self.mcp.clone())
        .with(outside);
        // A fresh reading of the time inside a long run (ADR 0065).
        #[cfg(feature = "clock")]
        let tools = tools.with(
            config
                .clock_on()
                .then(|| crate::clock::tool(crate::clock::zone(&config.memory.timezone))),
        );
        // The plan of an op (ADR `the-harness-fits-the-model`).
        #[cfg(feature = "op-plan")]
        let tools = tools.with(config.plan_settings().is_some().then(crate::op_plan::tool));
        let tools = self.own_tools(config, tools)?;
        // The files of an editor, in the op of an editor message (ADR
        // `the-assistant-in-an-editor`).
        #[cfg(feature = "acp")]
        let tools = tools.with(crate::editor::tools::tools(
            &self.live,
            config.editor.is_some_and(|editor| editor.run),
        ));
        #[cfg(feature = "skill-catalog")]
        let tools = {
            #[cfg(feature = "aletheia")]
            let meaning = self.skill_meaning(config)?;
            #[cfg(not(feature = "aletheia"))]
            let meaning = None;
            tools.with(self.skill_catalog_tool(config, meaning))
        };
        // The writer of task skills lists every other tool (ADR
        // `a-metaskill-writes-the-skill`).
        #[cfg(feature = "skills")]
        let tools = {
            let tools = tools.with(self.task_skill_tool(config)?);
            if let Some(writer) = &self.task_writer {
                writer.set_tools(crate::task_skill::listed(tools.all()));
            }
            tools
        };
        self.untrusted.learn(tools.all());
        Ok((tools, always))
    }

    /// The `discover_skills` tool, when `config` turns the skill catalog on.
    /// Skills reach the assistant only through the refine overlay, so it
    /// needs a `[refine]` section. It finds the skills that the listing
    /// leaves out (ADR `skills-behind-a-catalog`). The engine offers
    /// `load_skill` only with a skill, and the skill lens shows
    /// `discover_skills` only beside it. So the first skill adds both tools
    /// once, and each later skill that is not core changes no tool.
    /// With `meaning`, it ranks by the meaning too.
    #[cfg(feature = "skill-catalog")]
    fn skill_catalog_tool(
        &self,
        config: &Config,
        meaning: Option<crate::discover::ByMeaning>,
    ) -> Option<Arc<dyn autumn_harvest_agent::Tool>> {
        skill_catalog_on(config).then(|| crate::skill_catalog::tool(&self.skills_dir, meaning))
    }

    /// The meaning search of `discover_skills` over the mirror of the
    /// skills, when memory is on and the AletheiaDB store is open (ADR
    /// `catalogs-search-by-meaning`). Each search first brings the skills
    /// of the mirror level with the folder.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(all(feature = "skill-catalog", feature = "aletheia"))]
    fn skill_meaning(&mut self, config: &Config) -> Result<Option<crate::discover::ByMeaning>> {
        let Some(aletheia) = self
            .meaning_store(config)
            .filter(|_| skill_catalog_on(config))
        else {
            return Ok(None);
        };
        let owner = config.owner.as_str();
        let refresh = crate::mirror::KnowledgeMirror::new(&aletheia, &self.stores()?, owner)
            .with_skills(&self.skills_dir)
            .skills_only();
        let search = crate::mirror::MirrorSearch::new(
            &aletheia,
            littleguy_stores::aletheia::Mirrored::Skill,
            crate::mirror::skills_scope(owner),
            Some(Arc::new(refresh)),
        );
        Ok(Some(crate::discover::ByMeaning::new(Arc::new(search))))
    }

    /// The AletheiaDB store of a discover search, when memory is on and
    /// the store is open and up.
    #[cfg(all(
        any(feature = "catalog", feature = "skill-catalog"),
        feature = "aletheia"
    ))]
    fn meaning_store(
        &self,
        config: &Config,
    ) -> Option<Arc<littleguy_stores::aletheia::AletheiaStores>> {
        self.aletheia
            .clone()
            .filter(|_| config.memory.enabled && self.memory_down.is_none())
    }

    /// Mirrors each catalog tool of `tools` in the background, and ranks
    /// `discover_tools` by the meaning of the mirror (ADR
    /// `catalogs-search-by-meaning`). Nothing changes with the catalog
    /// off, or with memory off or down.
    #[cfg(all(feature = "catalog", feature = "aletheia"))]
    fn search_tools_by_meaning(&self, tools: &crate::tools::Tools, config: &Config) {
        let (Some(catalog), Some(aletheia)) = (tools.catalog(), self.meaning_store(config)) else {
            return;
        };
        let owner = config.owner.as_str();
        // A side thread has the same tools, so the main chat mirrors them.
        if !self.is_seated() {
            self.tool_mirror.mirror(&aletheia, owner, &catalog);
        }
        let search = crate::mirror::MirrorSearch::new(
            &aletheia,
            littleguy_stores::aletheia::Mirrored::Tool,
            crate::mirror::tools_scope(owner),
            None,
        );
        catalog.search_by(crate::discover::ByMeaning::new(Arc::new(search)));
    }

    /// The writer of task skills with `[skills] mode = "metaskill"`,
    /// `write_task_skill` when no gate can ask whether a message is a task
    /// with steps, and `propose_metaskill_edit` (ADR
    /// `a-metaskill-writes-the-skill`).
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(feature = "skills")]
    fn task_skill_tool(
        &mut self,
        config: &Config,
    ) -> Result<Vec<Arc<dyn autumn_harvest_agent::Tool>>> {
        self.task_writer = None;
        if config.skills.mode != littleguy_core::config::SkillMode::Metaskill {
            return Ok(Vec::new());
        }
        let stores = self.stores()?;
        let writer = crate::task_skill::Writer::new(
            Arc::clone(&self.writer_model),
            Arc::clone(&stores),
            self.skills_dir.clone(),
            config.refine.is_some(),
        );
        self.task_writer = Some(writer.clone());
        // A trial writes the task skill before its op, and it measures the
        // metaskill, so it neither writes nor edits one by a tool.
        if self.task_always {
            return Ok(Vec::new());
        }
        let mut tools = vec![crate::metaskill::edit::tool(&stores, &self.skills_dir)];
        if !gate_asks_procedure(config, &self.keys) {
            tools.push(crate::task_skill::tool(&writer));
        }
        Ok(tools)
    }

    /// Shares with the skill tools the consolidation of `config` and the
    /// tool calls of the run that drafts (ADR
    /// `skills-consolidate-before-accept`).
    #[cfg(feature = "skills")]
    fn share_skill_context(&self, config: &Config) {
        self.skills_dir.set_consolidate(config.skills.consolidate);
        self.skills_dir.set_mode(config.skills.mode);
        #[cfg(feature = "self-debug")]
        {
            let traces = std::sync::Arc::clone(self.live.traces());
            self.skills_dir
                .set_run_tools(std::sync::Arc::new(move |run_id: &str| {
                    traces.tools_of(run_id)
                }));
        }
    }

    /// `tools` and the assistant's own tools of `config`: its goals, ideas,
    /// wakes and skills, and its notes. Each lives in the memory store.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    fn own_tools(
        &mut self,
        config: &Config,
        mut tools: crate::tools::Tools,
    ) -> Result<crate::tools::Tools> {
        #[cfg(feature = "skills")]
        self.share_skill_context(config);
        if config.tools.plans {
            let plans = crate::plans::tools(
                &self.stores()?,
                #[cfg(feature = "followups")]
                &self.wake_links,
                // With no `[refine]`, the owner cannot accept a draft.
                #[cfg(feature = "skills")]
                config.refine.is_some().then_some(&self.skills_dir),
            );
            // A tick reads its work with `list_plans`, so the gate answers
            // there (ADR `a-tick-asks-the-gate-too`).
            #[cfg(feature = "gate")]
            let plans = plans.into_iter().map(|tool| {
                crate::gate::work::Worked::wrap(tool, &self.work_gate, &self.presence.watched)
            });
            tools = tools.with(plans);
        }
        #[cfg(feature = "subthreads")]
        {
            tools = self.thread_tools(config, tools)?;
        }
        #[cfg(feature = "patches")]
        {
            self.patches = self.patches_of(config)?;
            if let Some(patches) = &self.patches {
                tools = tools.with(crate::patches::tools(patches));
            }
        }
        #[cfg(feature = "projects")]
        if let Some(projects) = self.projects_of(config) {
            tools = tools.with(crate::projects::tools(&projects));
            #[cfg(feature = "house-rules")]
            if let Some(rules) = &projects.house_rules {
                tools = tools.with_house_rules(Arc::clone(rules));
            }
        }
        #[cfg(feature = "scripts")]
        {
            self.scripts = self.scripts_of(config)?;
            if let Some(scripts) = &self.scripts {
                tools = tools.with(crate::scripts::tools(scripts));
            }
        }
        #[cfg(feature = "jobs")]
        {
            #[cfg(feature = "followups")]
            let waker = self.job_waker(config)?;
            #[cfg(not(feature = "followups"))]
            let waker = None;
            if let Some(jobs) = self.jobs_of(config, waker) {
                let places = crate::jobs::Places {
                    sandbox: config.jobs.is_some(),
                    alerts: self.job_alerts(config),
                    #[cfg(feature = "project-sprite")]
                    projects: self.sprite_projects.clone(),
                    waker: self.thread_bell(),
                };
                tools = tools.with(crate::jobs::tools(&jobs, &places));
            }
        }
        // The run log reads the runtime database. Its views of the tick log
        // and the fetch counts read the memory store (ADRs 0025 and 0063),
        // which a daemon with memory and plans off does not open. Projects
        // open it for their verdicts (ADR `no-change-is-a-pass`), so the
        // view of the verdicts opens it too.
        #[cfg(feature = "self-debug")]
        if config.tools.runs {
            let verdicts = config.projects.is_some();
            let memory = if run_log_opens_store(config) {
                Some(self.stores()?)
            } else {
                None
            };
            let fetches = config.tools.web_fetch && config.memory.enabled;
            tools = tools.with(crate::runlog::tools(
                &self.runtime,
                memory.as_ref(),
                fetches,
                verdicts,
            ));
        }
        // Notes are memory, and the file switch covers them too. A daemon
        // with memory off opens no memory file for them.
        #[cfg(feature = "notes")]
        if config.tools.files && config.memory.enabled {
            // The AletheiaDB store mirrors each note change (ADR 0050).
            #[cfg(feature = "aletheia")]
            let mirror = self.aletheia.as_ref().map(|aletheia| {
                Arc::new(crate::notes::AletheiaNotes::new(
                    aletheia,
                    config.owner.as_str(),
                )) as Arc<dyn crate::notes::NoteMirror>
            });
            #[cfg(not(feature = "aletheia"))]
            let mirror = None;
            tools = tools.with(crate::notes::tools(&self.stores()?, mirror));
        }
        #[cfg(feature = "aletheia")]
        {
            tools = self.memory_tools(config, tools)?;
        }
        Ok(tools)
    }

    /// `tools` and the tools of the side threads: the lookup of a thread in
    /// the main chat, and the threads of the main chat.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(feature = "subthreads")]
    fn thread_tools(
        &mut self,
        config: &Config,
        mut tools: crate::tools::Tools,
    ) -> Result<crate::tools::Tools> {
        use super::subthreads::handoff::Handoff;
        if let Some(seat) = &self.seat {
            tools = tools.with([crate::subthreads::lookup::tool(&seat.main)]);
        }
        if let Some(host) = self.thread_host.clone() {
            let main = super::subthreads::tools::Main {
                stores: self.stores()?,
                host,
                mark: Arc::clone(&self.untrusted),
                watched: Arc::clone(&self.presence.watched),
                reports: cfg!(feature = "followups") && config.tools.plans,
            };
            // A heartbeat reads its due goals with `list_plans`, so the hint
            // to share them out is there (ADR
            // `a-heartbeat-hands-goals-to-threads`).
            tools = tools
                .mapped(|tool| Handoff::wrap(tool, config, main.reports, &main.watched))
                .with(super::subthreads::tools::tools(&main, config.tools.files));
        }
        Ok(tools)
    }

    /// Adds `recall`, and `connect` and `explore` where the build has them,
    /// when memory is on and the AletheiaDB store is open.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(feature = "aletheia")]
    fn memory_tools(
        &mut self,
        config: &Config,
        mut tools: crate::tools::Tools,
    ) -> Result<crate::tools::Tools> {
        // `recall` searches the AletheiaDB store, so it needs one (ADR 0047).
        if config.memory.enabled
            && let Some(aletheia) = self.aletheia.clone()
        {
            let aletheia = &aletheia;
            // Each search first brings the ideas, goals, skills and scripts
            // into the store (ADR 0050).
            #[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
            let refresh = {
                let mirror = crate::mirror::KnowledgeMirror::new(
                    aletheia,
                    &self.stores()?,
                    config.owner.as_str(),
                );
                #[cfg(feature = "skills")]
                let mirror = mirror.with_skills(&self.skills_dir);
                Some(Arc::new(mirror) as Arc<dyn crate::mirror::Refresh>)
            };
            #[cfg(not(any(feature = "plans", feature = "skills", feature = "scripts")))]
            let refresh = None;
            self.stores()?;
            tools = tools.with(vec![crate::recall::tool(
                aletheia,
                config.owner.as_str(),
                refresh.clone(),
                self.recall_filter(config),
            )]);

            // `connect` reads the same store through Muse (ADR 0049).
            #[cfg(feature = "semantic-reasoning")]
            {
                tools = tools.with(vec![crate::connect::tool(
                    aletheia,
                    config.owner.as_str(),
                    #[cfg(feature = "explore")]
                    refresh.clone(),
                    #[cfg(not(feature = "explore"))]
                    refresh,
                )]);
            }

            // `explore` reads it through more engines (ADR
            // `explore-the-memory`).
            #[cfg(feature = "explore")]
            {
                tools = tools.with(vec![crate::explore::tool(
                    aletheia,
                    config.owner.as_str(),
                    refresh,
                )]);
            }
        }
        Ok(tools)
    }

    /// The patches of `config` on the San Mateo proxy, when it has a
    /// `[patches]` section.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(feature = "patches")]
    fn patches_of(&mut self, config: &Config) -> Result<Option<Arc<crate::patches::Patches>>> {
        let Some(section) = &config.patches else {
            return Ok(None);
        };
        let Some((api, _)) = &self.api else {
            // An eval trial runs without San Mateo on purpose, so that is
            // no fault to warn about.
            if config.san_mateo.is_some() {
                tracing::warn!("the patch tools are off: San Mateo did not start");
            }
            return Ok(None);
        };
        let secrets = crate::house_keys::scannable(crate::house_keys::values(&self.keys, config));
        Ok(Some(Arc::new(crate::patches::Patches {
            github: crate::patches::github::Github::new(
                Arc::clone(api),
                &section.integration,
                &section.repo,
            ),
            base_branch: section.base.clone(),
            stores: self.stores()?,
            secrets: Arc::new(secrets),
        })))
    }

    /// The projects of `config`, when it has a `[projects]` section, San
    /// Mateo started, and git can sign in.
    #[cfg(feature = "projects")]
    fn projects_of(&mut self, config: &Config) -> Option<Arc<crate::projects::Projects>> {
        let projects = self.projects_built(config);
        #[cfg(feature = "project-sprite")]
        {
            self.sprite_projects = projects
                .clone()
                .filter(|projects| projects.config.any_sprite());
        }
        #[cfg(feature = "sandbox")]
        {
            self.local_projects = projects
                .clone()
                .filter(|projects| projects.config.projects.iter().any(|p| !p.sprite));
        }
        projects
    }

    /// The project tools of `config`, as [`Self::projects_of`] keeps them.
    #[cfg(feature = "projects")]
    fn projects_built(&mut self, config: &Config) -> Option<Arc<crate::projects::Projects>> {
        #[cfg(feature = "mutants")]
        {
            self.projects = None;
            self.mutants.update(None);
        }
        let section = config.projects.as_ref()?;
        let Some((api, _)) = &self.api else {
            // An eval trial runs without San Mateo on purpose, so that is
            // no fault to warn about.
            if config.san_mateo.is_some() {
                tracing::warn!("the project tools are off: San Mateo did not start");
            }
            return None;
        };
        let logins = crate::projects::login::Logins::of(
            section,
            |var| self.keys.get(var),
            self.accounts.as_ref(),
        );
        let logins = match logins {
            Ok(logins) => logins,
            Err(why) => {
                tracing::warn!(%why, "the project tools are off");
                return None;
            }
        };
        self.set_projects_dir(config);
        let secrets = crate::house_keys::scannable(crate::house_keys::values(&self.keys, config));
        let projects = crate::projects::Projects::new(
            section.clone(),
            self.projects_dir.clone(),
            logins,
            Arc::clone(api),
            secrets,
        );
        if projects.is_none() {
            tracing::warn!(
                "the project tools are off: set [projects] agent, because the token of the git proxy names no agent"
            );
        }
        // A project write of a run that no person watches needs the switch
        // of its project (the route kernel of each tool).
        let projects =
            projects.map(|projects| projects.with_attended(Arc::clone(&self.presence.attended)));
        // The rules of each repository join the results of its tools (ADR
        // `a-repository-brings-its-rules`).
        #[cfg(feature = "house-rules")]
        let projects = projects.map(|projects| {
            let mark = Arc::clone(&self.untrusted);
            projects.with_house_rules(Arc::new(crate::projects::house_rules::HouseRules::new(
                mark,
            )))
        });
        // Each conversation has a checkout of its own.
        #[cfg(feature = "subthreads")]
        let projects = projects
            .map(|projects| projects.with_seat(self.seat_number(), Arc::clone(&self.holds)))
            .map(|projects| {
                let own = self.seat.as_ref().and_then(|seat| seat.project.clone());
                projects.with_own_sprite(own)
            });
        // `no_change_needed` keeps its verdicts in the store (ADR
        // `no-change-is-a-pass`). Without the store, the tool is not offered.
        let projects = projects.map(|projects| match self.stores() {
            Ok(stores) => projects.with_verdicts(stores),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "no_change_needed is off");
                projects
            }
        });
        // The reviews keep their rounds in the store too (ADR
        // `fresh-eyes-before-a-pr`).
        #[cfg(feature = "change-review")]
        let projects = projects.map(|projects| match self.stores() {
            Ok(stores) => projects.with_reviews(crate::projects::change_review::Reviews {
                stores,
                model: Arc::clone(&self.model),
                find_eg: crate::projects::change_review::risk::find_eg,
            }),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "review_change is off");
                projects
            }
        });
        #[cfg(feature = "mutants")]
        return self.with_mutant_gate(config, projects);
        #[cfg(not(feature = "mutants"))]
        projects.map(Arc::new)
    }

    /// Gives `projects` the mutant gate when `[projects.mutants]` is on.
    /// Sends the runner the new settings. Each run goes to the project
    /// Sprite of its project (ADR `mutants-run-in-shards`).
    #[cfg(feature = "mutants")]
    fn with_mutant_gate(
        &mut self,
        config: &Config,
        projects: Option<crate::projects::Projects>,
    ) -> Option<Arc<crate::projects::Projects>> {
        let on = config
            .projects
            .as_ref()
            .is_some_and(|section| section.mutants.on);
        let mut settings = None;
        let projects = match projects {
            Some(projects) if on => match self.stores() {
                Ok(stores) => {
                    let alert = self.mutant_alert(config, &stores);
                    let projects = Arc::new(projects.with_gate(self.mutants.gate(stores)));
                    settings = Some(crate::mutants::Settings {
                        projects: Arc::clone(&projects),
                        steps: crate::projects::sprite_mutants::steps(Arc::clone(&projects)),
                        alert,
                    });
                    Some(projects)
                }
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), "the mutant gate is off");
                    Some(Arc::new(projects))
                }
            },
            projects => projects.map(Arc::new),
        };
        self.mutants.update(settings);
        self.projects.clone_from(&projects);
        projects
    }

    /// What tells the agent that a mutant run ended: a wake that is due now,
    /// in `stores`. `None` when `config` keeps no wakes.
    #[cfg(all(feature = "mutants", feature = "followups"))]
    fn mutant_alert(
        &self,
        config: &Config,
        stores: &Arc<SqliteStores>,
    ) -> Option<crate::mutants::Alert> {
        if !config.tools.plans {
            return None;
        }
        let stores = Arc::clone(stores);
        let links = self.wake_links.clone();
        Some(Arc::new(move |key: &str, text: &str| {
            let now = jiff::Timestamp::now().as_millisecond();
            match stores.add_due_wake(key, text, now) {
                Ok(_) => links
                    .changed
                    .store(true, std::sync::atomic::Ordering::SeqCst),
                Err(error) => tracing::warn!(%error, "the end of a mutant run booked no wake"),
            }
        }))
    }

    /// A build without follow-ups keeps no wakes.
    #[cfg(all(feature = "mutants", not(feature = "followups")))]
    #[expect(
        clippy::unused_self,
        reason = "the build with follow-ups reads the wake links"
    )]
    const fn mutant_alert(
        &self,
        _config: &Config,
        _stores: &Arc<SqliteStores>,
    ) -> Option<crate::mutants::Alert> {
        None
    }

    /// Points the folder of the checkouts at `[projects] dir`, from the
    /// folder of the config file when it is relative.
    /// `Config::expand_folders` already joins a relative `dir` when a
    /// config folder exists.
    #[cfg(feature = "projects")]
    pub(super) fn set_projects_dir(&self, config: &Config) {
        let Some(section) = &config.projects else {
            return;
        };
        let base = self.projects_base.clone().unwrap_or_default();
        self.projects_dir.set(match &section.dir {
            Some(dir) if dir.is_absolute() => dir.clone(),
            Some(dir) => base.join(dir),
            None => base.join("projects"),
        });
    }

    /// Points the scripts folder at `[scripts] dir`, or at the default.
    #[cfg(feature = "scripts")]
    pub(super) fn set_scripts_dir(&self) {
        let named = self
            .config
            .scripts
            .as_ref()
            .and_then(|scripts| scripts.dir.clone());
        self.scripts_dir
            .set(named.or_else(|| self.scripts_default.clone()));
    }

    /// The waker of the job registry. The end of a job books a wake. A
    /// wake lives with the goals and ideas, so it needs `[tools] plans`
    /// (ADR 0023). A reload can turn plans on or off, so each reload asks
    /// again.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(all(feature = "jobs", feature = "followups"))]
    pub(super) fn job_waker(
        &mut self,
        config: &Config,
    ) -> Result<Option<Arc<dyn crate::jobs::Waker>>> {
        if !(config.jobs.is_some() || self.jobs_on_sprites()) || !config.tools.plans {
            return Ok(None);
        }
        Ok(Some(Arc::new(crate::jobs::StoredWaker {
            stores: self.stores()?,
            links: self.wake_links.clone(),
        })))
    }

    /// The bell of the jobs of this side thread. The main chat uses the
    /// one of the registry.
    #[cfg(all(feature = "jobs", feature = "subthreads"))]
    fn thread_bell(&self) -> Option<Arc<dyn crate::jobs::Waker>> {
        self.seat.as_ref().map(|seat| Arc::clone(&seat.job_waker))
    }

    /// A build without side threads has the main chat only.
    #[cfg(all(feature = "jobs", not(feature = "subthreads")))]
    #[expect(
        clippy::unused_self,
        reason = "the build with side threads reads the seat"
    )]
    fn thread_bell(&self) -> Option<Arc<dyn crate::jobs::Waker>> {
        None
    }

    /// Whether the end of a job wakes this conversation. A side thread has a
    /// bell of its own, and the main chat hears through a booked wake.
    #[cfg(feature = "jobs")]
    const fn job_alerts(&self, config: &Config) -> bool {
        self.is_seated() || (cfg!(feature = "followups") && config.tools.plans)
    }

    /// A configured Sprite can run jobs. Saved results remain readable
    /// even after the last Sprite is removed.
    #[cfg(all(feature = "jobs", feature = "project-sprite"))]
    fn jobs_on_sprites(&mut self) -> bool {
        // Probing for old results must not create a fresh memory file.
        self.sprite_projects.is_some()
            || ((self.stores.is_some()
                || self.tenant.is_some()
                || crate::memory::path_for(&self.db).is_file())
                && self
                    .stores()
                    .is_ok_and(|stores| stores.has_job_results().unwrap_or(false)))
    }

    #[cfg(all(feature = "jobs", not(feature = "project-sprite")))]
    #[expect(clippy::unused_self, reason = "this build has no project Sprites")]
    const fn jobs_on_sprites(&self) -> bool {
        false
    }

    /// The background jobs of `config`, when it has a `[jobs]` section and
    /// the sandbox of the jobs started, or a project with a project Sprite.
    /// The first call builds the registry, and each later call keeps it.
    /// Each call gives it `waker`.
    #[cfg(feature = "jobs")]
    pub(super) fn jobs_of(
        &mut self,
        config: &Config,
        waker: Option<Arc<dyn crate::jobs::Waker>>,
    ) -> Option<Arc<crate::jobs::Jobs>> {
        let sprites = self.jobs_on_sprites();
        if config.jobs.is_none() && !sprites {
            return None;
        }
        if config.jobs.is_some() && self.jobs_runtime.is_none() {
            tracing::warn!("no job runs in the sandbox: it did not start");
            if !sprites {
                return None;
            }
        }
        if let Some(jobs) = self.jobs.clone() {
            // The registry belongs to the main chat, so its waker stays.
            if !self.is_seated() {
                jobs.set_waker(waker);
                #[cfg(feature = "project-sprite")]
                self.resume_jobs(&jobs);
            }
            return Some(jobs);
        }
        let running = config
            .jobs
            .map_or(littleguy_core::DEFAULT_JOBS_RUNNING, |jobs| jobs.running);
        let jobs = Arc::new(crate::jobs::Jobs::new(
            self.jobs_runtime.clone(),
            running,
            waker,
            true,
        ));
        #[cfg(feature = "project-sprite")]
        self.resume_jobs(&jobs);
        self.jobs = Some(Arc::clone(&jobs));
        Some(jobs)
    }

    /// Keeps the jobs on project Sprites in the store, and follows the ones
    /// that an older daemon left there. This needs no `[tools] plans`: only
    /// the wake at the end of a job does.
    #[cfg(all(feature = "jobs", feature = "project-sprite"))]
    fn resume_jobs(&mut self, jobs: &Arc<crate::jobs::Jobs>) {
        // The main chat keeps and follows the jobs of each side thread.
        if self.is_seated() {
            return;
        }
        if !jobs.is_kept() {
            match self.stores() {
                Ok(stores) => jobs.keep_in(stores),
                Err(error) => {
                    tracing::warn!(%error, "a restart will lose the running jobs");
                    return;
                }
            }
        }
        // A command that opens the daemon with no async runtime runs no job.
        if tokio::runtime::Handle::try_current().is_ok() {
            crate::projects::sprite_jobs::resume(jobs, self.sprite_projects.as_ref(), |seat| {
                self.starter_of(seat)
            });
        }
    }

    /// The conversation at `seat`, which started a job before a restart.
    #[cfg(all(feature = "jobs", feature = "project-sprite", feature = "subthreads"))]
    fn starter_of(&self, seat: u64) -> crate::projects::sprite_jobs::Starter {
        let thread = u32::try_from(seat)
            .ok()
            .and_then(|seat| littleguy_core::SubthreadId::new(seat).ok());
        let (Some(id), Some(stores)) = (thread, &self.stores) else {
            return crate::projects::sprite_jobs::Starter::default();
        };
        let thread = stores.subthread(id).unwrap_or_else(|error| {
            tracing::warn!(%error, %id, "the side thread of a job was not read");
            None
        });
        // The bell of a thread queues a message there, so it needs no
        // follow-ups.
        let waker = self.thread_host.clone().map(|host| {
            let bell = super::subthreads::JobBell::new(host, stores, id);
            Arc::new(bell) as Arc<dyn crate::jobs::Waker>
        });
        crate::projects::sprite_jobs::Starter {
            own: thread.and_then(|thread| thread.project),
            waker,
        }
    }

    /// A build without side threads has the main chat only.
    #[cfg(all(
        feature = "jobs",
        feature = "project-sprite",
        not(feature = "subthreads")
    ))]
    #[expect(
        clippy::unused_self,
        reason = "the build with side threads reads the seat"
    )]
    fn starter_of(&self, _seat: u64) -> crate::projects::sprite_jobs::Starter {
        crate::projects::sprite_jobs::Starter::default()
    }

    /// The saved scripts of `config`, when it has a `[scripts]` section and
    /// the sandbox of the scripts started.
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store does not open.
    #[cfg(feature = "scripts")]
    fn scripts_of(&mut self, config: &Config) -> Result<Option<Arc<crate::scripts::Scripts>>> {
        let Some(section) = &config.scripts else {
            return Ok(None);
        };
        let Some(runtime) = self.scripts_runtime.clone() else {
            tracing::warn!("the script tools are off: their sandbox did not start");
            return Ok(None);
        };
        self.scripts_dir
            .set(section.dir.clone().or_else(|| self.scripts_default.clone()));
        Ok(Some(Arc::new(crate::scripts::Scripts {
            stores: self.stores()?,
            runtime,
            dir: self.scripts_dir.clone(),
            #[cfg(feature = "skills")]
            skills: self.skills_dir.clone(),
        })))
    }

    /// The tools of the integrations that `config` turns on: Google, the
    /// API tools and the camel route tools. The second value says which of
    /// them have calls that always wait.
    #[cfg_attr(
        not(any(feature = "google", feature = "api", feature = "camel")),
        expect(clippy::unused_self, reason = "this build has no integration tools")
    )]
    fn integration_tools(
        &self,
        config: &Config,
    ) -> (
        Vec<Arc<dyn autumn_harvest_agent::Tool>>,
        crate::guard::Always,
    ) {
        type Tools = Vec<Arc<dyn autumn_harvest_agent::Tool>>;
        #[cfg(any(feature = "google", feature = "api"))]
        let reaches: Arc<dyn littleguy_tools::Reaches> = Arc::new(crate::ticks::CallReach {
            watched: Arc::clone(&self.presence.watched),
            grants: config.permissions.clone(),
        });
        #[cfg(feature = "google")]
        let google =
            crate::tools::google_tools(config.google.as_ref(), self.google.clone(), &reaches);
        #[cfg(not(feature = "google"))]
        let google: Tools = Vec::new();
        #[cfg(feature = "api")]
        let api = crate::tools::api_tools(config.api.as_ref(), self.api.as_ref(), &reaches);
        #[cfg(not(feature = "api"))]
        let api: Tools = Vec::new();
        #[cfg(feature = "camel")]
        let routes = crate::camel::route_tools(&config.camel, &self.camel.calls);
        #[cfg(not(feature = "camel"))]
        let routes: Tools = Vec::new();
        #[cfg(not(any(feature = "google", feature = "api", feature = "camel")))]
        let _ = config;
        let always = crate::guard::Always {
            google: !google.is_empty(),
            api: !api.is_empty(),
            routes: routes
                .iter()
                .any(|tool| tool.effect() == autumn_harvest_agent::ToolEffect::External),
        };
        (
            google
                .into_iter()
                .chain(api)
                .chain(routes)
                .collect::<Tools>(),
            always,
        )
    }

    /// The precheck of the ticks. A heartbeat tick asks first whether a goal
    /// is due or an idea waits. A reflection tick asks whether its pass is
    /// still pending (ADR 0045). A follow-up tick asks whether a booked wake
    /// is due (ADR `an-undone-wake-asks-no-model`).
    #[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
    fn precheck(&self, config: &Config, stores: Option<&Arc<SqliteStores>>) -> Due {
        // Only the heartbeat reads the config. The follow-up reads the store
        // too.
        #[cfg(not(feature = "heartbeat"))]
        let _ = config;
        #[cfg(not(any(feature = "heartbeat", feature = "followups")))]
        let _ = stores;
        Due {
            #[cfg(feature = "heartbeat")]
            plans: stores.cloned().filter(|_| config.tools.plans),
            #[cfg(feature = "heartbeat")]
            research: config.heartbeat.as_ref().is_some_and(|beat| beat.research),
            #[cfg(feature = "followups")]
            wakes: stores.cloned(),
            #[cfg(feature = "followups")]
            tick_time: Arc::clone(&self.tick_time),
            #[cfg(any(feature = "heartbeat", feature = "followups"))]
            verdict: Arc::clone(&self.verdict),
            #[cfg(feature = "reflection")]
            pass: Arc::clone(&self.pending_pass),
        }
    }

    /// The sandbox of the checkouts on this machine, when `[sandbox]` started
    /// and its backend shares a folder with the code.
    #[cfg(all(feature = "projects", feature = "sandbox"))]
    fn checkouts(
        &self,
        config: &Config,
        started: bool,
    ) -> Option<crate::sandbox::checkout::Checkouts> {
        self.local_projects.as_ref()?;
        let section = config.sandbox.as_ref().filter(|_| started)?;
        let secrets = config.secret_vars();
        crate::sandbox::checkout::Checkouts::new(section, secrets, &self.toolchains)
            .inspect_err(|why| tracing::warn!(%why, "no code runs in the checkout of a project"))
            .ok()
    }

    /// The guard of `config`: the tools and rules that make a call wait.
    /// `tools` are the tools of the assistant, before the catalog hides
    /// any: one of them can reach the index of the owner.
    pub(super) fn guard(
        &self,
        config: &Config,
        flow: autumn_harvest_agent::flow::FlowRules,
        sandbox: Option<crate::sandbox::Runtime>,
        always: crate::guard::Always,
        tools: &[Arc<dyn autumn_harvest_agent::Tool>],
    ) -> crate::guard::Guard {
        #[cfg(not(feature = "index-reflex"))]
        let _ = tools;
        #[cfg(all(feature = "projects", feature = "sandbox"))]
        let checkouts = self.checkouts(config, sandbox.is_some());
        #[cfg(all(feature = "projects", feature = "sandbox"))]
        let projects = checkouts.as_ref().and_then(|_| self.local_projects.clone());
        #[cfg(all(feature = "project-sprite", not(feature = "sandbox")))]
        let projects = None;
        #[cfg(feature = "project-sprite")]
        let projects = projects.or_else(|| self.sprite_projects.clone());
        crate::guard::Guard {
            timeout: Duration::from_secs(config.approvals.timeout_secs),
            flow,
            sandbox,
            untrusted: (!crate::sandbox::always_asks(config.sandbox.as_ref()))
                .then(|| Arc::clone(&self.untrusted)),
            code_unasked: crate::sandbox::never_asks(config.sandbox.as_ref()),
            host: crate::sandbox::host_dir(config.sandbox.as_ref()),
            seatbelt: config.sandbox.as_ref().is_some_and(|sandbox| {
                matches!(
                    sandbox.backend,
                    littleguy_core::SandboxBackend::Seatbelt { .. }
                )
            }),
            always,
            colleague: Arc::clone(self.untrusted.colleague()),
            preapproved: Arc::clone(self.untrusted.preapproved()),
            #[cfg(any(
                feature = "project-sprite",
                all(feature = "projects", feature = "sandbox")
            ))]
            projects,
            #[cfg(all(feature = "projects", feature = "sandbox"))]
            checkouts,
            #[cfg(all(feature = "project-sprite", feature = "jobs"))]
            background: self
                .jobs
                .clone()
                .map(|jobs| crate::projects::sprite_jobs::Background {
                    jobs,
                    alerts: self.job_alerts(config),
                    waker: self.thread_bell(),
                }),
            #[cfg(feature = "index-reflex")]
            index: crate::reflexes::index::Index::of(tools, &self.untrusted)
                .filter(|_| super::reflexes::index_is_built_in(&config.reflex))
                .map(Arc::new),
            #[cfg(feature = "index-reflex")]
            measure: crate::reflexes::measure::Measure::new(self.stores.clone()),
            #[cfg(feature = "reflexes")]
            book: None,
            live: Arc::clone(&self.live),
        }
    }

    /// Each reflex that runs now: the ones of the config and of the skills.
    #[cfg(feature = "reflexes")]
    pub(super) fn reflex_rules(&self) -> Vec<littleguy_core::reflex_rules::Reflex> {
        let rules = self.config.reflex.iter().cloned();
        #[cfg(feature = "skills")]
        let rules = rules.chain(self.skills_dir.reflexes().reflexes());
        rules.collect()
    }

    /// The reflexes of `config` over `tools`, before the catalog hides any
    /// (ADR `a-reflex-answers-a-move`).
    ///
    /// # Errors
    ///
    /// Returns an error when the memory store, which holds their switches,
    /// does not open.
    #[cfg(feature = "reflexes")]
    fn reflexes(
        &mut self,
        config: &Config,
        tools: &[Arc<dyn autumn_harvest_agent::Tool>],
    ) -> Result<Option<Arc<crate::reflexes::Book>>> {
        // A skill loads only with `[refine]`, and brings its reflexes then.
        #[cfg(feature = "skills")]
        let of_skills = config
            .refine
            .is_some()
            .then(|| self.skills_dir.reflexes().clone());
        #[cfg(not(feature = "skills"))]
        let of_skills = None;
        if config.reflex.is_empty() && of_skills.is_none() {
            return Ok(None);
        }
        let measure = crate::reflexes::measure::Measure::new(Some(self.stores()?));
        let repos = config
            .projects
            .iter()
            .flat_map(|projects| &projects.projects)
            .map(|project| (project.name.clone(), project.repo.clone()))
            .collect();
        let book = crate::reflexes::Book::new(
            &config.reflex,
            of_skills,
            tools,
            repos,
            measure,
            &self.untrusted,
        );
        #[cfg(feature = "skills")]
        let book = book.map(|book| book.with_skills(&self.skills_dir));
        Ok(book.map(Arc::new))
    }

    /// Sets the configured block sizes, for new scopes and the stored ones.
    #[cfg_attr(
        not(feature = "aletheia"),
        expect(clippy::unused_self, reason = "AletheiaDB keeps its limits in self")
    )]
    fn set_limits(&self, config: &Config, stores: Option<&Arc<SqliteStores>>) -> Result<()> {
        let limits = config.memory.block_sizes();
        if let Some(stores) = stores {
            stores.set_limits(&limits)?;
        }
        #[cfg(feature = "aletheia")]
        if let Some(aletheia) = &self.aletheia {
            aletheia.set_limits_soon(&limits);
        }
        Ok(())
    }

    /// The tools of the assistant as the harness gets them: `tools` with
    /// the summary and the catalog of `config`, learned by the mark, and
    /// traced.
    fn final_tools(&self, tools: crate::tools::Tools, config: &Config) -> crate::tools::Tools {
        #[cfg(not(any(feature = "self-debug", feature = "catalog")))]
        let _ = config;
        // The assistant can read what this load of the config turned on.
        #[cfg(feature = "self-debug")]
        let tools =
            crate::config_view::with_summary(tools, config, &self.boot, self.window, &self.keys);
        // The line comes after the summary, so it lists `config_summary` as
        // the catalog line does.
        tracing::info!(tools = ?tools.names(), "the assistant tools");
        // Each provider call says its goal and its intent (ADR
        // `a-provider-call-says-why`). It wraps the tools before the
        // catalog, so a call through a meta tool says it too.
        #[cfg(any(feature = "google", feature = "api"))]
        let tools = tools.purposed(&self.presence.goals);
        // Each tool that is not core waits behind the meta tools (ADR
        // `tools-behind-a-catalog`). The summary joins the catalog too.
        #[cfg(feature = "catalog")]
        let tools = tools.catalogued(&config.tools);
        // A discover call finds a catalog tool by its meaning too.
        #[cfg(all(feature = "catalog", feature = "aletheia"))]
        self.search_tools_by_meaning(&tools, config);
        // The mark counts a call of a tool that it does not know, so it
        // learns the final list, with the summary and the meta tools.
        self.untrusted.learn(tools.all());
        // The mask leaves a placeholder in an earlier call. No tool takes
        // it as a text.
        #[cfg(feature = "masking")]
        let tools = tools.uncopied();
        // Each tool call goes in the traces, so the tick log can say what a
        // tick did (ADR 0028).
        #[cfg(feature = "self-debug")]
        let tools = tools.traced(self.live.traces());
        // An editor and a chat page show each tool call as it starts and
        // ends (ADR `the-chat-says-what-it-does`).
        tools.watched(&self.live)
    }

    /// Builds the assistant and the parts around it from `config`.
    #[expect(
        clippy::too_many_lines,
        reason = "the assembly wires each part in one order, most behind its own feature"
    )]
    pub(super) fn assemble(&mut self, config: &Config, chats: &Arc<Chats>) -> Result<Assembled> {
        let wake = Wake::new(
            config.brief.as_ref(),
            config.heartbeat.as_ref(),
            Arc::clone(&self.armed_kind),
            Timestamp::now(),
        )?;
        let runtime =
            crate::sandbox::share(self.sandbox.as_ref().filter(|_| config.sandbox.is_some()));
        let (tools, always) = self.assistant_tools(config)?;
        let flow = config.flow.rules();
        // A tool that can ask for a connect needs the request store, even
        // when no flow rule asks (ADR `a-call-waits-for-a-connect`).
        // A project Sprite gives `run_code`, which the guard builds.
        #[cfg(feature = "project-sprite")]
        let sprite_code = self.sprite_projects.is_some();
        #[cfg(not(feature = "project-sprite"))]
        let sprite_code = false;
        let asks = crate::guard::Guard::asks(
            &flow,
            tools.all(),
            runtime.is_some() || always.any() || sprite_code,
        ) || can_ask_for_a_connect(config)
            || enforces(config);
        let stores = needs_stores(config, asks)
            .then(|| self.stores())
            .transpose()?;
        let mut models = self
            .batching
            .models(Arc::clone(&self.model), stores.as_ref())?;
        models.window = self.window;
        self.set_limits(config, stores.as_ref())?;
        let brief = config
            .brief
            .as_ref()
            .zip(stores.as_ref())
            .map(|(settings, stores)| {
                Arc::new(BriefDelivery::new(
                    settings,
                    Arc::clone(stores),
                    Arc::clone(chats),
                ))
            });
        let approvals = stores.clone().filter(|_| asks);
        // The engine sends a notice for each call that waits, and the
        // delivery keeps it.
        let delivery = crate::notices::Notices::new(brief, approvals.clone())
            .armed_by(Arc::clone(&self.armed_kind));
        #[cfg(feature = "heartbeat-chat")]
        let delivery = delivery.with_heartbeat(crate::heartbeat_chat::HeartbeatChat::of(
            config,
            stores.as_ref(),
            chats,
        ));
        let calls = stores
            .clone()
            .and_then(|log| crate::ticks::TickCalls::new(&config.permissions.caps, log));
        #[cfg(feature = "reflexes")]
        let book = self.reflexes(config, tools.all())?;
        let guard = approvals
            .is_some()
            .then(|| self.guard(config, flow, runtime, always, tools.all()));
        // The guard adds `run_code` after the other tools.
        #[cfg(feature = "reflexes")]
        let guard = guard.map(|guard| crate::guard::Guard {
            book: book.clone(),
            ..guard
        });
        // The reflexes wrap the tools before the catalog, so a call through
        // a meta tool gets them too.
        #[cfg(feature = "reflexes")]
        let tools = tools.reflexed(book.as_ref());
        let approver = config.approvals.approver.clone();
        // The main chat warns once for the threads too.
        if !self.is_seated() {
            warn_unreachable(config, &self.services);
        }
        refuse_left_out(config)?;
        #[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
        let precheck = self.precheck(config, stores.as_ref());
        #[cfg(feature = "aletheia")]
        let aletheia = self.aletheia.clone();
        #[cfg(feature = "aletheia")]
        let memory_up = self.memory_down.is_none();
        #[cfg(not(feature = "aletheia"))]
        let memory_up = true;
        let memory = stores
            .filter(|_| config.memory.enabled && memory_up)
            .map(|stores| {
                // AletheiaDB holds the blocks and the log when it opened at
                // start (ADR 0047).
                #[cfg(feature = "aletheia")]
                if let Some(aletheia) = aletheia {
                    return (
                        crate::memory::Stores::Aletheia(aletheia, stores),
                        self.runtime.as_path(),
                    );
                }
                (
                    crate::memory::Stores::Sqlite(stores),
                    self.runtime.as_path(),
                )
            });
        let model = Arc::clone(&self.model);
        let tools = self.final_tools(tools, config);
        // The context gate asks about each catalog tool (ADR
        // `a-gate-picks-the-context`).
        #[cfg(feature = "gate")]
        let armed = arm_gate(config, &tools, &self.keys);
        // Each tool call gets a span (ADR `opentelemetry`).
        let tools = tools.spanned();
        // A source run of `sweep` reads the files of the assistant (ADR
        // 0044).
        #[cfg(feature = "research")]
        let tools = crate::research::with_files(tools, config);
        #[cfg(test)]
        {
            self.tools = tools.all().to_vec();
        }
        #[cfg(feature = "skills")]
        let names = tools.names().into_iter().map(str::to_owned).collect();
        #[cfg(feature = "session-cases")]
        let read_tools = tools
            .all()
            .iter()
            .filter(|tool| tool.effect() == autumn_harvest_agent::ToolEffect::ReadOnly)
            .map(|tool| tool.name().to_owned())
            .collect();
        let assistant = harness(
            config,
            &models,
            super::Databases {
                memory,
                runtime: &self.runtime,
            },
            delivery,
            tools,
            guard,
            crate::guard::Holds {
                runs: self.presence.clone(),
                mark: Arc::clone(&self.untrusted),
                colleague: Arc::clone(self.untrusted.colleague()),
                preapproved: Arc::clone(self.untrusted.preapproved()),
                tick_calls: calls,
                grants: config.permissions.clone(),
                project_ticks: crate::ticks::ProjectTicks::of_config(config),
            },
        );
        #[cfg(feature = "refine")]
        let (assistant, refine) = super::refine::attach(
            assistant,
            config,
            self.overlay_db(),
            self.tenant.as_deref(),
            model,
        )?;
        #[cfg(not(feature = "refine"))]
        let _ = model;
        let assistant = assistant.live_sink(Arc::clone(&self.live) as Arc<dyn LiveSink>);
        #[cfg(any(feature = "heartbeat", feature = "reflection", feature = "followups"))]
        let assistant = assistant.precheck(Arc::new(precheck));
        #[cfg(feature = "gate")]
        {
            self.work_gate.arm(
                config,
                armed.gate.clone(),
                armed.tick_tools,
                &self.skills_dir,
            );
            (self.gate, self.gate_tools) = (armed.gate, armed.tools);
        }
        // The steps of a skill record name these tools (ADR
        // `skills-consolidate-before-accept`).
        #[cfg(feature = "skills")]
        self.skills_dir.set_tools(names);
        #[cfg(feature = "session-cases")]
        {
            self.read_tools = read_tools;
        }
        Ok(Assembled {
            harness: assistant,
            wake,
            approvals,
            approver,
            #[cfg(feature = "refine")]
            refine,
        })
    }
}

/// Whether the gate of `config` asks whether a message is a task with
/// steps. Only a gate that asks coarse questions does (ADR
/// `a-metaskill-writes-the-skill`).
#[cfg(all(feature = "skills", feature = "gate"))]
fn gate_asks_procedure(config: &Config, keys: &crate::house_keys::HouseKeys) -> bool {
    config
        .gate
        .as_ref()
        .and_then(|gate| crate::gate::build(gate, |name| keys.get(name)))
        .is_some_and(|gate| gate.coarse())
}

/// A build with no gate asks nothing.
#[cfg(all(feature = "skills", not(feature = "gate")))]
const fn gate_asks_procedure(_config: &Config, _keys: &crate::house_keys::HouseKeys) -> bool {
    false
}

/// A context gate and the catalog tools that it asks about.
#[cfg(feature = "gate")]
struct Armed {
    /// The gate, or `None` when none runs.
    gate: Option<Arc<dyn littleguy_core::gate::Gate>>,
    /// The name and summary of each catalog tool.
    tools: Vec<(String, String)>,
    /// The tools of `tools` that a tick may call.
    tick_tools: Vec<(String, String)>,
}

/// The context gate of `config`, and the name and summary of each catalog
/// tool of `tools` that it asks about (ADR `a-gate-picks-the-context`).
#[cfg(feature = "gate")]
fn arm_gate(
    config: &Config,
    tools: &crate::tools::Tools,
    keys: &crate::house_keys::HouseKeys,
) -> Armed {
    let gate = config
        .gate
        .as_ref()
        .and_then(|gate| crate::gate::build(gate, |name| keys.get(name)));
    #[cfg(feature = "catalog")]
    let listed = tools.catalog().map_or_else(Vec::new, |catalog| {
        catalog
            .names()
            .into_iter()
            .filter_map(|name| {
                catalog.get(name).map(|entry| {
                    (
                        name.to_owned(),
                        crate::catalog::summary(&entry.definition.description),
                    )
                })
            })
            .collect()
    });
    #[cfg(not(feature = "catalog"))]
    let listed = {
        let _ = tools;
        Vec::new()
    };
    // A tick may not call each tool. A line that names a refused tool costs
    // the tick a call.
    #[cfg(feature = "catalog")]
    let tick_tools = {
        let projects = crate::ticks::ProjectTicks::of_config(config);
        let acts = config.unattended_acts();
        let may = |name: &str| {
            tools.all().iter().any(|tool| {
                tool.name() == name
                    && crate::ticks::may_call(tool.as_ref(), &config.permissions, &projects, acts)
            })
        };
        listed
            .iter()
            .filter(|(name, _): &&(String, String)| may(name))
            .cloned()
            .collect()
    };
    #[cfg(not(feature = "catalog"))]
    let tick_tools = Vec::new();
    Armed {
        gate,
        tools: listed,
        tick_tools,
    }
}

/// Whether a tool of `config` can ask for a connect: a local San Mateo, or
/// a remote with a grant, with the API tools, the Google tools or the
/// project tools. With `bearer_env`, San Mateo in memory keeps one
/// connection for each integration, so no tool asks there.
fn can_ask_for_a_connect(config: &Config) -> bool {
    let grants = config.san_mateo.as_ref().is_some_and(|section| {
        section
            .remote
            .as_ref()
            .is_none_or(littleguy_core::RemoteSanMateo::is_grant)
    });
    grants && (config.api.is_some() || config.google.is_some() || config.projects.is_some())
}

/// Whether the gate of `[reversibility] mode = "enforce"` can make a call
/// wait (ADR `the-owner-undoes-a-step`).
fn enforces(config: &Config) -> bool {
    config
        .reversibility
        .is_some_and(|section| section.mode == littleguy_core::ReversibilityMode::Enforce)
}

/// Whether a load of `config` opens the memory store. The brief and a
/// heartbeat that writes to a chat keep their sent reports there, and the guard keeps its calls that wait, when `asks`.
/// The tick rule counts the calls of named tools there too. So each opens
/// the store even when memory is off.
fn needs_stores(config: &Config, asks: bool) -> bool {
    config.memory.enabled
        || config.gate.is_some()
        || config.brief.is_some()
        || config
            .heartbeat
            .as_ref()
            .is_some_and(|beat| beat.deliver.chat().is_some())
        || asks
        || config.tools.plans
        || !config.permissions.caps.is_empty()
        || config.model.batches()
}

/// Refuses a section that this build leaves out, so a reload fails as the
/// start does (ADR 0026).
#[cfg_attr(
    all(
        feature = "compaction",
        feature = "research",
        feature = "scripts",
        feature = "clock",
        feature = "masking",
        feature = "steady-window",
        feature = "catalog",
        feature = "skill-catalog",
        feature = "op-plan"
    ),
    expect(
        clippy::unnecessary_wraps,
        clippy::missing_const_for_fn,
        reason = "this build has every section, so nothing is refused"
    )
)]
fn refuse_left_out(config: &Config) -> Result<()> {
    #[cfg(not(feature = "compaction"))]
    if config.compaction.is_some_and(|section| section.enabled) {
        anyhow::bail!(crate::features::missing("[compaction]", "compaction"));
    }
    #[cfg(not(feature = "op-plan"))]
    if config.plan.is_some_and(|section| section.enabled) {
        anyhow::bail!(crate::features::missing("[plan]", "op-plan"));
    }
    #[cfg(not(feature = "research"))]
    if config.research.is_some() {
        anyhow::bail!(crate::features::missing("[research]", "research"));
    }
    #[cfg(not(feature = "scripts"))]
    if config.scripts.is_some() {
        anyhow::bail!(crate::features::missing("[scripts]", "scripts"));
    }
    #[cfg(not(feature = "clock"))]
    if config.clock == Some(true) {
        anyhow::bail!(crate::features::missing("clock = true", "clock"));
    }
    #[cfg(not(feature = "masking"))]
    if config.mask_tool_results_over.is_some_and(|over| over > 0) {
        anyhow::bail!(crate::features::missing(
            "mask_tool_results_over",
            "masking"
        ));
    }
    #[cfg(not(feature = "steady-window"))]
    if config.steady_window == Some(true) {
        anyhow::bail!(crate::features::missing(
            "steady_window = true",
            "steady-window"
        ));
    }
    #[cfg(not(feature = "catalog"))]
    if config.tools.catalog == Some(true) {
        anyhow::bail!(crate::features::missing(
            "[tools] catalog = true",
            "catalog"
        ));
    }
    #[cfg(not(feature = "catalog"))]
    if !config.tools.catalog_keep.is_empty() {
        anyhow::bail!(crate::features::missing("[tools] catalog_keep", "catalog"));
    }
    #[cfg(not(feature = "skill-catalog"))]
    if config.skills.catalog == Some(true) {
        anyhow::bail!(crate::features::missing(
            "[skills] catalog = true",
            "skill-catalog"
        ));
    }
    #[cfg(not(feature = "skill-catalog"))]
    if !config.skills.catalog_keep.is_empty() {
        anyhow::bail!(crate::features::missing(
            "[skills] catalog_keep",
            "skill-catalog"
        ));
    }
    let _ = config;
    Ok(())
}

/// The senders that the config allows, which an unpair keeps.
pub(super) fn config_allowed(config: &Config) -> BTreeSet<SenderId> {
    config
        .discord
        .allowed
        .iter()
        .chain(&config.slack.allowed)
        .cloned()
        .collect()
}

/// The answer to a reload. `held` names what an op in a wait does not see
/// yet ([`Daemon::held_sections`]).
pub(super) fn reloaded(merge: &Merge, held: Option<HeldSections>) -> Response {
    let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect();
    Response::Reloaded {
        applied: names(&merge.applied),
        restart: names(&merge.restart),
        notes: merge.notes.clone(),
        held,
    }
}

impl Daemon {
    /// The config that runs.
    #[cfg(test)]
    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.kit.config
    }

    /// Sets the config file that a reload reads, and the owner when the
    /// file names none.
    #[must_use]
    pub fn with_config_file(mut self, file: PathBuf, default_owner: Option<String>) -> Self {
        self.kit.file = Some(file);
        self.kit.default_owner = default_owner;
        self
    }

    /// Sets the host toolchains of the start, for a test.
    #[cfg(all(test, feature = "sandbox", target_os = "linux"))]
    #[must_use]
    pub fn with_toolchains(mut self, toolchains: crate::sandbox::ToolchainWatch) -> Self {
        self.kit.toolchains = toolchains;
        self
    }

    /// Sets the config folder. A relative path of the config starts there.
    #[must_use]
    pub fn with_config_dir(mut self, dir: PathBuf) -> Self {
        self.kit.folder = Some(dir);
        self
    }

    /// The config folder: the folder that the start set, else the folder
    /// of the config file.
    #[must_use]
    pub fn config_dir(&self) -> Option<&Path> {
        self.kit
            .folder
            .as_deref()
            .or_else(|| self.config_file().and_then(Path::parent))
    }

    /// Sets `$HOME`. A reload expands `~` in a folder of the config to it
    /// (ADR `folders-the-config-names`).
    #[must_use]
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.kit.home = home;
        self
    }

    /// Looks at the config file every `every`, for a test.
    #[cfg(all(test, feature = "camel"))]
    #[must_use]
    pub const fn with_watch_every(mut self, every: Duration) -> Self {
        self.kit.watch_every = every;
        self
    }

    /// The config file that a reload reads, if any.
    #[must_use]
    pub fn config_file(&self) -> Option<&Path> {
        self.kit.file.as_deref()
    }

    /// Reads the config file again, and applies it.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon has no config file, the file does
    /// not parse, or the new parts do not build. The old config then runs
    /// on.
    pub fn reload_file(&mut self) -> Result<Merge> {
        let file = self
            .kit
            .file
            .clone()
            .context("this daemon runs without a config file, so it cannot reload one")?;
        let text = std::fs::read_to_string(&file)
            .with_context(|| format!("reading {}", file.display()))?;
        let mut next = Config::parse_with_owner(&text, self.kit.default_owner.as_deref())
            .with_context(|| format!("reading {}", file.display()))?;
        // The config folder, not the folder of the file: for the text of
        // `LG_CONFIG_TOML`, the file is beside the database (issue #163).
        let folder = self.config_dir().map(crate::paths::absolute_folder);
        next.expand_folders(folder.as_deref(), self.kit.home.as_deref())
            .with_context(|| format!("reading {}", file.display()))?;
        // The eval trials read the text that this reload accepts, never the
        // file as it is later (ADR `a-skill-proves-its-gain`).
        #[cfg(feature = "skills")]
        let previous = self.config_text.replace(text);
        let merged = self.reload(next);
        #[cfg(feature = "skills")]
        if merged.is_err() {
            self.config_text = previous;
        }
        // The side threads have the new config before the owner reads that
        // it applied.
        self.publish();
        merged
    }

    /// Applies `next`. Each live section takes its new value. Each section
    /// that starts something at start keeps its old value until a restart.
    ///
    /// # Errors
    ///
    /// Returns an error when the new parts do not build, for example a bad
    /// brief schedule. Nothing changes then.
    pub fn reload(&mut self, next: Config) -> Result<Merge> {
        let merge = merge(&self.kit.config, next);
        let merge = self.kit.with_new_toolchain(merge);
        for note in &merge.notes {
            tracing::warn!("{note}");
        }
        if merge.is_empty() {
            if !merge.restart.is_empty() {
                tracing::warn!(restart = ?merge.restart, "these parts apply at the next start");
            }
            return Ok(merge);
        }
        let config = merge.config.clone();
        let built = self.kit.assemble(&config, &self.chats)?;
        let table = routing(&config, self.owner_uid, &self.store, &self.kit.services)?;
        // The memory passes run in the main chat only.
        if !self.kit.is_seated() {
            crate::memory::schedule(&mut self.rt, &config.memory)?;
        }
        #[cfg(feature = "subthreads")]
        {
            self.thread_profile = super::subthreads::profile_of(&self.kit, &built.harness);
        }
        sqlite::register(&mut self.rt, Arc::new(built.harness));
        // New code can block a run in a new place, so the next tick drives.
        // A new assistant makes the kept list name the wrong run. A new
        // schedule can move the wake, so the next check reads it again.
        self.quiet = None;
        self.listed = None;
        *self
            .woke
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.routing = table;
        self.config_allowed = config_allowed(&config);
        // A plan that did not change keeps its arm, so a wake that went out
        // does not go out again. A plan that went away turns the timer off.
        let plan_changed =
            config.brief != self.kit.config.brief || config.heartbeat != self.kit.config.heartbeat;
        if plan_changed {
            // A reflection that did not run yet survives the new plan, also
            // when it is armed.
            #[cfg(feature = "reflection")]
            let pending = self.planned_waits();
            let old = std::mem::replace(&mut self.wake, built.wake);
            // The tick of a due wake can still be open. The new plan waits
            // for it.
            if let (Some(wake), Some(old)) = (self.wake.as_mut(), old) {
                wake.keep_due(&old, (self.clock)());
            }
            #[cfg(feature = "reflection")]
            if let Some(planned) = pending {
                self.plan(planned);
            }
            self.disarm = self.wake.is_none();
        }
        // A new plan reads the booked wakes again. A change to `[tools]
        // plans` also reads them, because the plan holds a booked wake
        // only with plans on.
        #[cfg(feature = "followups")]
        if plan_changed || config.tools.plans != self.kit.config.tools.plans {
            self.kit
                .wake_links
                .changed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.approvals = built.approvals;
        // A side thread reads the approver of the main chat, which only the
        // main chat sets.
        if !(cfg!(feature = "thread-notices") && self.kit.is_seated()) {
            self.approver.set(built.approver);
        }
        #[cfg(feature = "refine")]
        {
            self.refine = built.refine;
        }
        let old = std::mem::replace(&mut self.kit.config, config);
        #[cfg(feature = "aletheia")]
        if let Some(record) = &self.kit.stores {
            self.kit.configure_capture(record);
        }
        // Two reloads can come before the engine reads the profile again.
        // The engine then still runs on the first config.
        self.profile_read.get_or_insert_with(|| Box::new(old));
        // The engine reads the profile again before the next op.
        self.reload_due = true;
        // The refine loop or the skills folder may have changed.
        #[cfg(feature = "skills")]
        {
            self.skills_stamp = None;
            self.send_eval_settings();
        }
        tracing::info!(applied = ?merge.applied, restart = ?merge.restart, "the config reloaded");
        Ok(merge)
    }

    /// The profile sections that the op in a wait does not see, with the
    /// request that it waits on. The op finishes on the profile of its
    /// start (issue #487).
    ///
    /// It compares with the profile that the engine read last, not with the
    /// config before this reload. The file watch often takes a save first,
    /// and `lg reload` then changes nothing but must still say what waits.
    pub(super) fn held_sections(&self) -> Option<HeldSections> {
        let approval = self.waiting?;
        let read = self.profile_read.as_deref()?;
        let sections = profile_changes(read, &self.kit.config);
        (!sections.is_empty()).then(|| HeldSections {
            approval,
            sections: sections.into_iter().map(String::from).collect(),
        })
    }
}

/// How often the daemon looks at its config file.
pub(super) const WATCH_EVERY: Duration = Duration::from_secs(2);

/// The change stamp of `file`: its modification time and its length.
fn stamp(file: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Watches `file` every `every`, and asks the job loop for a reload when
/// it changes. A file that goes away changes nothing, and a file that
/// comes back reloads. It ends when the job loop ends.
pub(super) async fn watch(
    file: PathBuf,
    every: Duration,
    jobs: tokio::sync::mpsc::WeakSender<super::Sent>,
    uid: u32,
) {
    let mut seen = stamp(&file);
    let mut ticker = tokio::time::interval(every);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let now = stamp(&file);
        if now == seen {
            continue;
        }
        seen = now;
        if now.is_none() {
            continue;
        }
        let Some(tx) = jobs.upgrade() else { return };
        let (reply, answer) = tokio::sync::oneshot::channel();
        let job = super::Job::Socket {
            uid,
            request: crate::protocol::Request::Reload,
            reply,
        };
        if tx.send(super::Sent::from(job)).await.is_err() {
            return;
        }
        drop(tx);
        if answer.await.is_err() {
            return;
        }
    }
}

/// Runs a reload for the job loop: the daemon first, then the camel
/// routes. Only the owner may.
#[cfg_attr(
    not(feature = "camel"),
    expect(
        clippy::unused_async,
        clippy::needless_pass_by_ref_mut,
        reason = "the camel routes await and change the context, and the job loop has one signature"
    )
)]
pub(super) async fn reload_job(
    daemon: &mut Daemon,
    camel: &mut Option<crate::camel::Camel>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    jobs: &tokio::sync::mpsc::WeakSender<super::Sent>,
    uid: u32,
) -> Response {
    if uid != daemon.owner_uid {
        tracing::warn!(uid, "refused a reload");
        return Response::Error {
            message: String::from("only the owner of the daemon may do that"),
        };
    }
    #[cfg(feature = "camel")]
    {
        // The routes are checked first, so a bad route changes nothing.
        let next = daemon
            .kit
            .file
            .as_deref()
            .map(|file| Config::load_with_owner(file, daemon.kit.default_owner.as_deref()))
            .transpose()
            .ok()
            .flatten();
        if let Some(next) = next
            && let Err(error) = crate::camel::check_routes(&next.camel)
        {
            return Response::Error {
                message: format!("{error:#}"),
            };
        }
    }
    let merge = match daemon.reload_file() {
        Ok(merge) => merge,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "the reload failed");
            return Response::Error {
                message: format!("{error:#}"),
            };
        }
    };
    // The mapper writes the clock line of each camel message, so a new
    // clock switch or time zone needs a new mapper too (ADR 0065). Routes
    // that did not change run on.
    #[cfg(feature = "camel")]
    let remap = merge.applied.contains(&"camel")
        || merge.applied.contains(&"memory")
        || merge.applied.contains(&"clock");
    #[cfg(feature = "camel")]
    if remap
        && let Err(error) = reload_camel(
            daemon.camel_mapper(&daemon.kit.config),
            daemon.kit.runtime.clone(),
            camel,
            tasks,
            jobs,
        )
        .await
    {
        return Response::Error {
            message: format!("the config applied, but the camel routes did not: {error:#}"),
        };
    }
    #[cfg(not(feature = "camel"))]
    let _ = (camel, tasks, jobs);
    reloaded(&merge, daemon.held_sections())
}

/// Runs the camel routes of `mapper`. The first route starts camel, with
/// its dead letters in `db`. The daemon is not `Sync`, so this future
/// holds no borrow of it.
#[cfg(feature = "camel")]
async fn reload_camel(
    mapper: crate::camel::Mapper,
    db: PathBuf,
    camel: &mut Option<crate::camel::Camel>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    jobs: &tokio::sync::mpsc::WeakSender<super::Sent>,
) -> Result<()> {
    if let Some(running) = camel {
        return running.reload(mapper).await;
    }
    if mapper.routes.is_empty() {
        return Ok(());
    }
    let asker = super::replies::asker(jobs.clone());
    let started = crate::camel::Camel::start(mapper, &db, asker).await?;
    if let Some(tx) = jobs.upgrade() {
        let pump = crate::camel::pump(started.inbound(), tx, |apply| {
            super::Sent::from(super::Job::Camel(apply))
        });
        tasks.push(tokio::spawn(pump));
    }
    *camel = Some(started);
    Ok(())
}

#[cfg(test)]
mod tests;
