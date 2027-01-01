//! `lg`: the littleguy command.
//!
//! - `lg serve` runs the daemon. It owns the database and the assistant.
//! - `lg chat <text>` sends one message to the daemon and prints the answer.
//! - `lg run <task>` runs one task in its own process, with no daemon and
//!   no socket, prints the answer and exits ([`one_shot`]). A harness such
//!   as Harbor calls it once per task, then reads the trajectory.
//! - `lg pair <code>`, `lg pairs` and `lg unpair <sender>` manage who may
//!   talk to the assistant on Discord and Slack.
//! - `lg connect <integration>`, `lg connections` and `lg disconnect` manage
//!   the OAuth accounts that San Mateo keeps tokens for.
//!
//! With `DISCORD_BOT_TOKEN` set, `lg serve` also answers Discord direct
//! messages. With `SLACK_BOT_TOKEN` and `SLACK_APP_TOKEN` set, it answers
//! Slack direct messages over Socket Mode. With `SLACK_BOT_TOKEN`,
//! `SLACK_SIGNING_SECRET` and `[hooks]`, Slack calls the hooks instead.
//! Each token comes from the environment only. Each `[[camel.route]]` of
//! the config feeds the assistant too.
//!
//! `lg serve --model claude`, `openai` or `openrouter` talks to a hosted
//! model. Each reads its key as a house key: sealed with `lg keys`, or from
//! the environment (ADR 0040). The key never shows in a process list.
//!
//! - `lg keys set`, `import`, `list`, `remove` and `reseal` keep the house
//!   keys sealed with the ring of `LG_SAN_MATEO_KEY`, so the environment
//!   holds one secret.
//!
//! Each integration is a cargo feature ([`features`]). A config that needs
//! a feature that this build leaves out fails at start.

// `println!` panics when the reader of a pipe is gone. Print with [`out`].
#![deny(clippy::print_stdout)]

// The allocator of each `lg` process (ADR `lg-allocates-with-mimalloc`).
// Valgrind tools that replace malloc, such as DHAT and memcheck, see no
// call of it. `cargo xtask profile` builds those runs without the feature.
#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "ahead-ics")]
mod ahead_ics;
mod approvals;
#[cfg(feature = "trajectory")]
mod atif;
mod batch;
mod brief;
#[cfg(feature = "camel")]
mod camel;
#[cfg(not(feature = "camel"))]
#[path = "camel_off.rs"]
mod camel;
#[cfg(feature = "catalog")]
mod catalog;
mod chats;
#[cfg(feature = "memory-cleanup")]
mod cleanup;
mod client;
mod client_prompts;
mod clock;
#[cfg(feature = "self-debug")]
mod config_view;
#[cfg(feature = "fact-conflicts")]
mod conflicts;
#[cfg(feature = "semantic-reasoning")]
mod connect;
mod daemon;
#[cfg(any(feature = "catalog", feature = "skill-catalog"))]
mod discover;
mod disk;
#[cfg(feature = "durability")]
mod durability;
mod edit_route;
#[cfg(feature = "acp")]
mod editor;
mod empty_vars;
mod engine_note;
#[cfg(feature = "explore")]
mod explore;
#[cfg(feature = "fact-overwrite")]
mod facts;
mod features;
mod fnv;
#[cfg(feature = "gate")]
mod gate;
mod guard;
#[cfg(feature = "aletheia")]
mod harvest;
#[cfg(feature = "heartbeat-chat")]
mod heartbeat_chat;
#[cfg(feature = "held-memory")]
mod held;
mod house_keys;
#[cfg(feature = "jobs")]
mod jobs;
mod local;
#[cfg(feature = "masking")]
mod masking;
mod memory;
mod memory_health;
mod message_cap;
#[cfg(feature = "skills")]
mod metaskill;
#[cfg(feature = "aletheia")]
mod mirror;
#[cfg(feature = "mutants")]
mod mutants;
#[cfg(feature = "notes")]
mod notes;
mod notices;
#[cfg(feature = "oauth")]
mod oauth;
mod one_shot;
#[cfg(feature = "op-plan")]
mod op_plan;
mod out;
mod owner_profile;
mod pairs;
#[cfg(feature = "patches")]
mod patches;
mod paths;
#[cfg(feature = "plans")]
mod plan_tool;
mod plans;
#[cfg(feature = "projects")]
mod projects;
#[cfg(feature = "prompt-optimizer")]
mod prompt_evals;
mod protocol;
mod purpose;
#[cfg(feature = "aletheia")]
mod recall;
#[cfg(feature = "compaction")]
mod recap;
#[cfg(feature = "refine")]
mod refine;
#[cfg(feature = "reflection")]
mod reflection;
#[cfg(feature = "reflexes")]
mod reflexes;
mod request_parts;
#[cfg(feature = "research")]
mod research;
#[cfg(feature = "self-debug")]
mod runlog;
mod same_tools;
mod sandbox;
#[cfg(all(feature = "skills", feature = "scripts"))]
mod script_docs;
#[cfg(feature = "scripts")]
mod scripts;
#[cfg(feature = "session-cases")]
mod session_cases;
#[cfg(feature = "skill-catalog")]
mod skill_catalog;
#[cfg(feature = "skills")]
mod skill_consolidate;
#[cfg(feature = "skills")]
mod skill_evals;
#[cfg(feature = "skills")]
mod skill_merge;
#[cfg(feature = "skills")]
mod skill_vet;
#[cfg(feature = "skills")]
mod skills;
#[cfg(feature = "research")]
mod source_files;
mod sprite_task;
#[cfg(feature = "stale-notes")]
mod stale_notes;
mod stamp;
mod start_steps;
#[cfg(feature = "steady-window")]
mod steady_window;
#[cfg(feature = "subthreads")]
mod subthreads;
#[cfg(all(feature = "research", feature = "aletheia"))]
mod support;
mod system;
#[cfg(feature = "skills")]
mod task_skill;
mod telemetry;
#[cfg(feature = "subthreads")]
mod thread_models;
#[cfg(feature = "thread-picker")]
mod thread_picker;
mod threads_command;
mod ticks;
mod tidy;
#[cfg(any(feature = "plans", feature = "patches", feature = "notes"))]
mod tool_input;
#[cfg(any(feature = "masking", feature = "compaction", feature = "catalog"))]
mod tool_name;
#[cfg(any(
    feature = "aletheia",
    feature = "compaction",
    feature = "history",
    feature = "masking",
    feature = "skills",
    feature = "trajectory"
))]
mod tool_pairs;
mod tools;
#[cfg(feature = "self-debug")]
mod trace;
#[cfg(feature = "masking")]
mod uncopied;
#[cfg(feature = "reversibility")]
mod undo_steps;
mod unread;
mod wake;
#[cfg(feature = "followups")]
mod wake_tool;
#[cfg(feature = "research")]
mod warm;
mod watched;
mod web;
mod window;
mod window_cap;
mod workspace_blobs;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use autumn_harvest_agent::AgentModel;
use clap::{Parser, Subcommand, ValueEnum};
#[cfg(feature = "discord")]
use littleguy_channels::{DiscordRest, discord};
#[cfg(feature = "slack")]
use littleguy_channels::{SlackApi, slack};
use littleguy_core::Config;
#[cfg(feature = "claude")]
use littleguy_models::ClaudeModel;
use littleguy_models::OfflineModel;
#[cfg(feature = "openai")]
use littleguy_models::{OpenAiModel, Provider};

use crate::paths::Env;
use crate::protocol::{Request, Response};

/// An always-on personal agent on autumn-harvest.
#[derive(Debug, Parser)]
#[command(name = "lg", version, about)]
struct Cli {
    /// The daemon socket. Defaults to `<data home>/littleguy/lg.sock`.
    #[arg(long, global = true, env = "LG_SOCKET")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Connect a local `ChatGPT` plan in your browser.
    #[cfg(feature = "chatgpt-plan")]
    ChatgptLogin,
    /// List models available through the connected `ChatGPT` plan. With
    /// `LG_CHATGPT_PLAN_TOKEN` and `LG_BASE_URL` set, ask the relay that
    /// holds the plan, such as zerg.
    #[cfg(feature = "chatgpt-plan")]
    ChatgptModels,
    /// Print the connected `ChatGPT` plan grant as one line of JSON, for
    /// the Model keys page of zerg, and forget it on this host. Only one
    /// holder may refresh a grant, so the grant leaves this host.
    #[cfg(feature = "chatgpt-plan")]
    ChatgptExport,
    /// Run the daemon.
    Serve(ServeArgs),
    /// Send one message and print the answer.
    Chat(ChatArgs),
    /// Serve an editor such as Zed over the Agent Client Protocol on stdin
    /// and stdout, as a bridge to the running `lg serve`. Add it to Zed as
    /// a custom agent with the command `lg` and the argument `acp` (ADR
    /// `the-assistant-in-an-editor`). With `--run`, each session of the
    /// editor talks to a fresh assistant in this process instead.
    #[cfg(feature = "acp")]
    Acp(AcpArgs),
    /// Run one task in this process and exit: no daemon, no socket.
    ///
    /// The answer goes to stdout and the log to stderr. The exit status is
    /// 0 when the task ended with an answer, 1 when it did not (an error, a
    /// call that waits for an approval, an early stop or `--timeout`), and
    /// 2 when it could not start. `SIGINT`, `SIGTERM` and `SIGHUP` stop it
    /// as `--timeout` does, with 128 and the number of the signal. Without
    /// `--db`, it runs on a fresh database in a private temp folder that
    /// goes at the end.
    Run(Box<one_shot::RunArgs>),
    /// Let the stranger who got `code` talk to the assistant.
    Pair {
        /// The code from the pairing message, such as `ABCD-1234`.
        code: String,
    },
    /// List the senders that may talk to the assistant.
    Pairs,
    /// Take a paired sender off its channel.
    Unpair {
        /// The sender id, such as `discord:123456789012345678`.
        sender: String,
    },
    /// Print a link that connects an account of a San Mateo integration:
    /// an OAuth sign-in, or a page that takes an API key.
    Connect {
        /// The integration key from the config, such as `google`.
        integration: String,
    },
    /// List the OAuth connections.
    Connections,
    /// Delete one OAuth connection.
    Disconnect {
        /// The integration key.
        integration: String,
        /// The connection id, from `lg connections`.
        connection: String,
    },
    /// List the calls that wait for an approval or for a connect.
    Approvals,
    /// List the side threads: more conversations with the same assistant
    /// beside the main chat, with its memory, config, skills and tools
    /// (ADR `a-littleguy-has-side-threads`).
    Threads {
        /// Without a command, it lists the threads.
        #[command(subcommand)]
        command: Option<threads_command::ThreadsCommand>,
    },
    /// Show what wakes the assistant next: its booked wakes, the goal
    /// checks, the brief slots and the armed heartbeat, and whether that
    /// heartbeat spends a model call (ADR `the-owner-looks-ahead`).
    Ahead {
        /// The window in hours, up to 168.
        #[arg(long, default_value_t = littleguy_core::ahead::DEFAULT_HOURS)]
        hours: u32,
        /// Print the list as an iCalendar file, one event for each wake,
        /// for a calendar to import (ADR `the-owner-adds-ahead-to-a-calendar`).
        #[cfg(feature = "ahead-ics")]
        #[arg(long)]
        ics: bool,
    },
    /// Show what the assistant did on its own lately: a tally of each kind
    /// of tick, how many ended with no model call, and the newest ticks
    /// with their outcomes (ADR `the-owner-looks-back`).
    Lately {
        /// The window in hours, up to 168.
        #[arg(long, default_value_t = littleguy_core::lately::DEFAULT_HOURS)]
        hours: u32,
    },
    /// Show the reversibility counters of the assistant: each tool call
    /// that ran under `[reversibility] mode = "shadow"`, and what the gate
    /// of `enforce` would have asked or denied (ADR
    /// `write-reversibility-in-shadow`). With `clear`, trust the class of a
    /// tool again (ADR `the-owner-undoes-a-step`).
    Reversibility {
        /// Without a command, it shows the counters and changes nothing.
        #[command(subcommand)]
        command: Option<ReversibilityCommand>,
    },
    /// Show the reflexes: the short texts that `lg` adds to the result of a
    /// tool call, and whether each one changes what the assistant does (ADR
    /// `a-reflex-answers-a-move`). With `set`, turn the switch of one.
    /// With `try`, run one over the past calls.
    Reflexes {
        /// Without a command, it shows the reflexes and changes nothing.
        #[command(subcommand)]
        command: Option<ReflexesCommand>,
    },
    /// Show the diary: what each local day cost, beside the ticks that ran
    /// on their own that day (ADR `the-owner-reads-the-diary`).
    Diary {
        /// The days, today first, up to 30.
        #[arg(long, default_value_t = littleguy_core::diary::DEFAULT_DAYS)]
        days: u32,
    },
    /// Show when in the week you write, by local weekday and hour, and the
    /// hours when you never do, with the `[heartbeat] quiet` line that
    /// keeps the heartbeat still then (ADR `the-owner-sees-when-they-write`).
    Rhythm {
        /// The days to read, up to now, up to 90.
        #[arg(long, default_value_t = littleguy_core::rhythm::DEFAULT_DAYS)]
        days: u32,
    },
    /// Show how long the morning brief waited each day before you first
    /// wrote, and the `[brief] schedule` line that has it ready a quarter
    /// hour before you (ADR `the-brief-meets-the-owner`).
    BriefWait {
        /// The days to read, up to now, up to 90.
        #[arg(long, default_value_t = littleguy_core::brief_wait::DEFAULT_DAYS)]
        days: u32,
    },
    /// Show the hosts that `web_fetch` read, the most pages first, how
    /// many came back thin, and whether a browser would help (ADR
    /// `the-owner-sees-what-the-assistant-reads`). It writes nothing.
    Sources {
        /// The days to read, up to now, up to 90.
        #[arg(long, default_value_t = littleguy_core::sources::DEFAULT_DAYS)]
        days: u32,
    },
    /// Show what the assistant spent on models, by model and by chat, from
    /// its cost ledger (ADR spend-of-an-agent). The chats show when a side
    /// thread ran in the window. The line of the main chat holds the ticks
    /// and the skill trials too (ADR a-side-thread-shows-its-cost).
    Spend {
        /// The window in days, up to now, 1 at least. The ledger keeps the
        /// runs of `[runs] keep_days`, and the answer says when the window
        /// is longer.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        days: u32,
    },
    /// List the past conversations of the web and the CLI, or show one by
    /// its id. It reads only: it cannot continue an old one.
    History {
        /// The id of the conversation to show.
        id: Option<i64>,
        /// Find the turns that you wrote that hold this phrase, newest
        /// first, each with the id of its conversation (ADR
        /// `the-owner-finds-a-past-conversation`). Letters match in either
        /// case. The phrase also matches inside a word, so `number 1`
        /// finds `number 19`.
        #[arg(long, conflicts_with = "id", value_name = "WORDS")]
        find: Option<String>,
    },
    /// Run the call that waits as request `id`. A call that waits for an
    /// account needs `lg connect` instead, and goes on by itself after it.
    Approve {
        /// The request number, from `lg approvals`.
        id: i64,
    },
    /// Refuse the call that waits as request `id`.
    Deny {
        /// The request number, from `lg approvals`.
        id: i64,
        /// Why, for the assistant.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Undo an earlier step of the op that waits, and each step after it.
    /// It needs `[reversibility] mode = "enforce"`. The undo runs before
    /// the next turn of the assistant, so then approve or deny the request
    /// (ADR `the-owner-undoes-a-step`).
    Undo {
        /// The step, from `lg approvals`: its `round:position` or its call
        /// id.
        call: String,
        /// The request number. Without it, the request that waits.
        #[arg(long)]
        request: Option<i64>,
    },
    /// Say what happened to an earlier call whose outcome nobody knows. It
    /// lifts the hold on its tool. Then approve or deny the request (ADR
    /// `the-owner-undoes-a-step`).
    Reconcile {
        /// The request number, from `lg approvals`.
        id: i64,
        /// What happened.
        happened: protocol::Happened,
    },
    /// Print a one-time link that signs a browser in to the web pages.
    Ui,
    /// Read the config file again. Most sections apply at once.
    Reload,
    /// Start a new conversation. Memory, notes and the workspace stay.
    New,
    /// Search the memory of the assistant by meaning, as its `recall`
    /// tool does. It reads only, and calls no model (ADR 0061).
    Recall {
        /// What to look for.
        query: String,
        /// What to search: facts, episodes, notes, ideas, goals, skills,
        /// scripts, findings, pages or all.
        #[arg(long)]
        what: Option<String>,
        /// The most hits.
        #[arg(long)]
        limit: Option<u64>,
        /// Search the memory as it was then: an RFC 3339 time or a date.
        /// `now` searches only what is current. Leave it out to search
        /// every time.
        #[arg(long)]
        as_of: Option<String>,
    },
    /// Show the health of the memory store: counts, size on disk, call
    /// latency and errors. With `--label`, list the newest nodes of that
    /// label. With `--node`, show one node with its versions and edges. It
    /// reads only (ADR `memory-health`).
    Memory {
        /// List the newest nodes of this label, such as Fact or Episode.
        #[arg(long, conflicts_with = "node")]
        label: Option<String>,
        /// Show the node with this id.
        #[arg(long)]
        node: Option<u64>,
        /// The most nodes of a list.
        #[arg(long)]
        limit: Option<u64>,
        /// List, keep or drop the memory writes that wait for you, or list
        /// and restore the entries that a newer fact ended.
        #[command(subcommand)]
        held: Option<HeldCommand>,
    },
    /// Show the disk: free space, each Rust build folder and cargo cache,
    /// and the last build sweep. With `--sweep`, sweep the builds now
    /// (ADR `old-builds-leave-the-disk`).
    Disk {
        /// Sweep now, under the rules of the hourly sweep.
        #[arg(long)]
        sweep: bool,
        /// With `--sweep`, also remove every build that no build holds.
        #[arg(long, requires = "sweep")]
        idle: bool,
    },
    /// List the patches that the assistant proposed, and their PRs.
    Patches,
    /// Show, open or decline one patch of the assistant.
    #[command(subcommand)]
    Patch(PatchCommand),
    /// List the mutant runs of the pushed branches: the no-gain log. With
    /// `--open`, open the branch of a no-gain run as a PR anyway.
    Mutants {
        /// Only the runs of this project.
        #[arg(long, conflicts_with = "open")]
        project: Option<String>,
        /// The run whose branch to open anyway.
        #[arg(long)]
        open: Option<i64>,
    },
    /// Read the skills of the assistant.
    #[command(subcommand)]
    Skills(SkillsCommand),
    /// List the saved scripts, the drafts that wait and the recent runs.
    Scripts,
    /// Show, accept, decline or retire one saved script.
    #[command(subcommand)]
    Script(ScriptCommand),
    /// Propose, list and activate profile overlays of the assistant.
    #[command(subcommand)]
    Refine(RefineCommand),
    /// Seal the house keys, such as the model keys, with the key ring of
    /// `LG_SAN_MATEO_KEY`. A change applies at the next start.
    #[cfg(feature = "sealed-keys")]
    Keys(KeysArgs),
    /// Show the move of the memory to new embeddings: its phase, how many
    /// old vectors it took off, and the backup. It reads the journal beside the
    /// memory, so it works while `lg serve` starts.
    #[cfg(feature = "aletheia")]
    Embeddings(EmbeddingsArgs),
}

/// The arguments of `lg embeddings`.
#[cfg(feature = "aletheia")]
#[derive(Debug, clap::Args)]
struct EmbeddingsArgs {
    /// The database. The memory directory lives beside it, or on the
    /// durable memory when the config has a `[durability]`.
    #[arg(long, env = "LG_DB")]
    db: Option<PathBuf>,
    /// The config of `lg serve`. It says where the durable memory lives.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Print the journal as JSON.
    #[arg(long)]
    json: bool,
}

/// Prints the state of the move of the memory to new embeddings.
#[cfg(feature = "aletheia")]
fn embeddings(args: &EmbeddingsArgs, env: &Env) -> Result<bool> {
    let db = match &args.db {
        Some(db) => db.clone(),
        None => env.db()?,
    };
    // A home with no config keeps its memory beside the database. Two
    // sources of one config are still an error.
    let config = env
        .text_config(args.config.as_deref(), env.user.as_deref())?
        .or_else(|| load_config(args.config.as_deref(), env).ok());
    let dir = memory::directory(config.as_ref(), &db);
    out::line(&memory::move_status(&dir, args.json)?)?;
    Ok(true)
}

/// The arguments of `lg keys`.
#[cfg(feature = "sealed-keys")]
#[derive(Debug, clap::Args)]
struct KeysArgs {
    /// The database. The sealed file lives beside it.
    #[arg(long, env = "LG_DB")]
    db: Option<PathBuf>,
    /// The config file, which names more variables for `import`.
    #[arg(long, env = "LG_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: house_keys::cli::KeysCommand,
}

/// Runs one `lg keys` command on standard input, and prints its text.
#[cfg(feature = "sealed-keys")]
fn keys(args: KeysArgs, env: &Env) -> Result<bool> {
    let db = match args.db {
        Some(db) => db,
        None => env.db()?,
    };
    let config = match &args.command {
        house_keys::cli::KeysCommand::Import { names } if names.is_empty() => {
            Some(load_config(args.config.as_deref(), env)?)
        }
        _ => None,
    };
    let store = house_keys::Store::beside(&db);
    let text = args.command.run(
        &store,
        config.as_ref(),
        &house_keys::process_env(),
        std::io::stdin().lock(),
    )?;
    out::line(&text)?;
    Ok(true)
}

/// The `lg reversibility` commands.
#[derive(Debug, Subcommand)]
enum ReversibilityCommand {
    /// Trust the class of `tool` again, after it broke that class (ADR
    /// `the-owner-undoes-a-step`).
    Clear {
        /// The tool, from `lg reversibility`.
        tool: String,
    },
}

/// The `lg reflexes` commands.
#[derive(Debug, Subcommand)]
enum ReflexesCommand {
    /// Turn the switch of a reflex: `off`, `measured` (one task in four is
    /// held back, and a useless text goes quiet) or `always`.
    Set {
        /// The reflex, from `lg reflexes`.
        name: String,
        /// `off`, `measured` or `always`. `measured` starts its numbers
        /// again from zero.
        #[arg(value_parser = reflex_switch)]
        switch: littleguy_core::reflex_verdict::Switch,
    },
    /// Show in how many past tasks a reflex would have spoken. It changes
    /// nothing and calls no model.
    Try {
        /// The reflex, from `lg reflexes`.
        #[arg(required_unless_present = "draft", conflicts_with = "draft")]
        name: Option<String>,
        /// Try the reflexes of this skill draft, from `lg skills`.
        #[arg(long)]
        draft: Option<i64>,
    },
}

/// The request of `lg reflexes` with `command`.
fn reflexes_request(command: Option<ReflexesCommand>) -> Request {
    match command {
        None => Request::Reflexes,
        Some(ReflexesCommand::Set { name, switch }) => Request::SetReflex { name, switch },
        Some(ReflexesCommand::Try { name, draft }) => draft.map_or_else(
            || Request::TryReflex {
                name: name.unwrap_or_default(),
            },
            |draft| Request::TryDraftReflexes { draft },
        ),
    }
}

/// The switch position that `word` names.
fn reflex_switch(word: &str) -> Result<littleguy_core::reflex_verdict::Switch, String> {
    littleguy_core::reflex_verdict::Switch::of_word(word)
        .ok_or_else(|| String::from("use off, measured or always"))
}

/// The `lg refine` commands. Each one needs a `[refine]` section.
#[derive(Debug, Subcommand)]
enum RefineCommand {
    /// Ask the model for an overlay from the assistant transcript. The
    /// overlay waits until you activate it.
    Propose,
    /// List the overlay versions. `*` marks the active one.
    List,
    /// Print one overlay version.
    Show {
        /// The version, from `lg refine list`.
        version: u64,
    },
    /// Store an overlay JSON file as a new version. It is not active.
    Put {
        /// The file. `{}` is the config profile with no change.
        file: PathBuf,
    },
    /// Make the assistant run on one version from its next message.
    Activate {
        /// The version, from `lg refine list`.
        version: u64,
    },
    /// Activate the version that was active before the current one. A
    /// second rollback undoes the first.
    Rollback,
    /// The prompt cases that the optimizer measures (ADR
    /// `a-prompt-edit-proves-itself`).
    Case {
        /// What to do with the cases.
        #[command(subcommand)]
        command: CaseCommand,
    },
    /// Start a run of the prompt optimizer: it diagnoses the failed train
    /// trials, writes one edit per cause and judges the best on held-out
    /// cases. A winner waits until you activate it.
    Optimize,
    /// Measure a system prompt that you wrote against the one that runs
    /// now, on the held-out cases. It saves nothing.
    Measure {
        /// The file with the whole new text of `system`.
        file: PathBuf,
    },
    /// List prompt and skill improvement runs, newest first, and size the next prompt run.
    Runs,
    /// Print one prompt run: its causes, edits, verdicts and trials.
    Run {
        /// The run, from `lg refine runs`.
        id: i64,
    },
}

/// The `lg refine case` commands.
#[derive(Debug, Subcommand)]
enum CaseCommand {
    /// Save a case: a task and the checks of its answer. A case has a
    /// fixed train or held-out side.
    Add {
        /// One message to the assistant.
        task: String,
        /// Text that the answer must hold. Give it once per check.
        #[arg(long)]
        contains: Vec<String>,
        /// Text that the answer must not hold. Give it once per check.
        #[arg(long)]
        absent: Vec<String>,
        /// The case to change, from `lg refine case list`. A new case
        /// without it.
        #[arg(long)]
        id: Option<String>,
    },
    /// List the cases, with their sides.
    List,
    /// Delete a case.
    Rm {
        /// The case, from `lg refine case list`.
        id: String,
    },
}

impl RefineCommand {
    /// The request of this command.
    ///
    /// # Errors
    ///
    /// Returns an error when the overlay file of `put` does not read.
    fn request(self) -> Result<Request> {
        Ok(match self {
            Self::Propose => Request::RefinePropose,
            Self::List => Request::Overlays,
            Self::Show { version } => Request::OverlayShow { version },
            Self::Put { file } => Request::OverlayPut {
                overlay: std::fs::read_to_string(&file)
                    .with_context(|| format!("reading {}", file.display()))?,
            },
            Self::Activate { version } => Request::OverlayActivate {
                version,
                expected: None,
            },
            Self::Rollback => Request::OverlayRollback,
            Self::Case { command } => match command {
                CaseCommand::Add {
                    task,
                    contains,
                    absent,
                    id,
                } => {
                    use littleguy_core::skill_gate::Check;
                    let checks = contains
                        .into_iter()
                        .map(Check::Contains)
                        .chain(absent.into_iter().map(Check::Absent))
                        .collect();
                    Request::PromptCasePut { id, task, checks }
                }
                CaseCommand::List => Request::PromptCases,
                CaseCommand::Rm { id } => Request::PromptCaseDelete { id },
            },
            Self::Optimize => Request::PromptOptimize { key: None },
            Self::Measure { file } => Request::PromptMeasure {
                system: std::fs::read_to_string(&file)
                    .with_context(|| format!("reading {}", file.display()))?,
                key: None,
            },
            Self::Runs => Request::PromptCases,
            Self::Run { id } => Request::PromptRun { id },
        })
    }
}

/// One patch of the assistant (ADR 0042).
#[derive(Debug, Subcommand)]
enum PatchCommand {
    /// Print the patch whole: its body and its diff.
    Show {
        /// The patch id, from `lg patches`.
        id: i64,
    },
    /// Print the diff, ask, and open the patch as a draft PR.
    Open {
        /// The patch id, from `lg patches`.
        id: i64,
    },
    /// Decline the patch.
    Decline {
        /// The patch id, from `lg patches`.
        id: i64,
        /// Why, for the assistant.
        #[arg(long)]
        reason: Option<String>,
    },
}

/// The request of `lg mutants`: an open of the run `open`, or the log.
fn mutants_request(project: Option<String>, open: Option<i64>) -> Request {
    open.map_or(Request::MutantRuns { project }, |id| {
        Request::OpenMutantBranch { id }
    })
}

/// Runs one `lg patch` command. An open prints the diff and opens only on
/// a `y`, with the digest of the diff that it printed.
async fn patch(socket: &Path, command: PatchCommand) -> Result<bool> {
    let id = match &command {
        PatchCommand::Show { id }
        | PatchCommand::Open { id }
        | PatchCommand::Decline { id, .. } => *id,
    };
    let listing = client::send(socket, &Request::Patches).await?;
    let Response::Patches { patches, .. } = &listing else {
        let (text, _) = client::render(&listing);
        out::line(&text)?;
        return Ok(false);
    };
    let Some(found) = patches.iter().find(|patch| patch.id == id) else {
        out::line(&format!("error: there is no patch {id}. Run `lg patches`"))?;
        return Ok(false);
    };
    match command {
        PatchCommand::Show { .. } => {
            out::line(&client::render_patch(found))?;
            Ok(true)
        }
        PatchCommand::Open { .. } => {
            out::line(&client::render_patch(found))?;
            out::raw(&format!("Open patch {id} as a draft PR? [y/N] "))?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            if !line.trim().eq_ignore_ascii_case("y") {
                out::line(&format!("patch {id} still waits"))?;
                return Ok(false);
            }
            let request = Request::OpenPatch {
                id,
                digest: found.digest.clone(),
            };
            ask(socket, &request).await
        }
        PatchCommand::Decline { reason, .. } => {
            ask(socket, &Request::DeclinePatch { id, reason }).await
        }
    }
}

/// The memory writes from outside text that wait for the owner (ADR
/// `outside-text-is-held-apart`), the entries that a newer fact ended (ADR
/// `a-fact-ends-what-it-makes-false`), and the merges of entities (ADR
/// `memory-is-an-entity-graph`).
#[derive(Debug, Subcommand)]
enum HeldCommand {
    /// List the writes that wait, oldest first.
    Held,
    /// Print the write, ask, and keep it: it goes into the block, clean.
    Keep {
        /// The held id, from `lg memory held`.
        id: i64,
    },
    /// Drop the write. The block stays as it is.
    Drop {
        /// The held id, from `lg memory held`.
        id: i64,
    },
    /// List the entries that a newer fact ended in the last 30 days.
    Ended,
    /// Write an ended entry into its block again, with its old date. A newer
    /// fact with the same subject and relation ends, and `lg memory ended`
    /// lists it.
    Restore {
        /// The end id, from `lg memory ended`.
        id: i64,
    },
    /// End an entry that is wrong. `lg memory ended` lists it, and `lg
    /// memory restore` brings it back.
    End {
        /// The whole entry, as the block holds it.
        text: String,
        /// The label of its block.
        #[arg(long, default_value = "memory")]
        block: String,
    },
    /// Record that two names are one thing, such as "Mark" and "the
    /// owner". A recall then follows both.
    Merge {
        /// The first name, as a fact writes it.
        a: String,
        /// The second name.
        b: String,
    },
    /// End each merge of one name.
    Unmerge {
        /// The name.
        name: String,
    },
}

/// Runs one `lg memory held` command. A keep prints the write and keeps it
/// only on a `y`, with the digest of the write that it printed.
async fn held(socket: &Path, command: HeldCommand) -> Result<bool> {
    let id = match command {
        HeldCommand::Held => return ask(socket, &Request::MemoryHeld).await,
        HeldCommand::Drop { id } => return ask(socket, &Request::MemoryDrop { id }).await,
        HeldCommand::Ended => return ask(socket, &Request::MemoryEnded).await,
        HeldCommand::Restore { id } => return ask(socket, &Request::MemoryRestore { id }).await,
        HeldCommand::End { text, block } => {
            return ask(socket, &Request::MemoryEnd { block, text }).await;
        }
        HeldCommand::Merge { a, b } => return ask(socket, &Request::MemoryMerge { a, b }).await,
        HeldCommand::Unmerge { name } => {
            return ask(socket, &Request::MemoryUnmerge { name }).await;
        }
        HeldCommand::Keep { id } => id,
    };
    let listing = client::send(socket, &Request::MemoryHeld).await?;
    let Response::MemoryHeld { entries } = &listing else {
        let (text, _) = client::render(&listing);
        out::line(&text)?;
        return Ok(false);
    };
    let Some(found) = entries.iter().find(|entry| entry.id == id) else {
        out::line(&format!(
            "error: no held write {id} waits. Run `lg memory held`"
        ))?;
        return Ok(false);
    };
    out::line(&client::render_held_item(found))?;
    out::raw(&format!("Keep held write {id} in memory? [y/N] "))?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if !line.trim().eq_ignore_ascii_case("y") {
        out::line(&format!("held write {id} still waits"))?;
        return Ok(false);
    }
    let request = Request::MemoryKeep {
        id,
        digest: found.digest.clone(),
    };
    ask(socket, &request).await
}

/// The skills of the assistant (ADR `skills-consolidate-before-accept`).
#[derive(Debug, Subcommand)]
enum SkillsCommand {
    /// Print the clusters of skills that do the same thing, their
    /// overlaps, and the categories over their cap. It writes nothing.
    Cluster,
    /// Print each kept skill beside the message ops that loaded it, the
    /// idle skills first, and what the idle ones cost each system prompt
    /// (ADR `the-owner-sees-which-skills-earn-their-place`). It writes
    /// nothing.
    Shelf {
        /// The days to read, up to now, up to 90.
        #[arg(long, default_value_t = littleguy_core::shelf::DEFAULT_DAYS)]
        days: u32,
    },
    /// Vet each kept skill and script, or the one named, as a dry run
    /// (ADR `a-skill-is-vetted-for-its-use`). It prints each verdict and
    /// its ops, and changes no listing, label or accept.
    Vet {
        /// The skill or script to vet.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        name: Option<String>,
        /// Vet every kept skill and script.
        #[arg(long)]
        all: bool,
        /// Print the verdicts only. The vet has no other mode yet.
        #[arg(long, required = true)]
        dry_run: bool,
    },
    /// Print the test cases that littleguy made from your past messages
    /// (ADR `skill-cases-come-from-real-work`): each task, the words that
    /// corrected the reply, and the checks of the answer. A skill must not
    /// do worse on them than no skill.
    Cases {
        /// The skill, or every skill and draft.
        name: Option<String>,
        /// Drop the case with this number. Its message gives that skill no
        /// other case.
        #[arg(long, value_name = "CASE", conflicts_with = "name")]
        drop: Option<littleguy_core::SessionCaseId>,
        /// Change the case with this number to the one in `--file`.
        #[arg(long, value_name = "CASE", requires = "file", conflicts_with_all = ["name", "drop"])]
        edit: Option<littleguy_core::SessionCaseId>,
        /// The changed case as JSON: `{"task": "...", "checks":
        /// [{"contains": "..."}, {"absent": "..."}]}`.
        #[arg(long, value_name = "FILE", requires = "edit")]
        file: Option<PathBuf>,
    },
    /// Improve a kept skill (ADR `a-kept-skill-improves`): a run edits one
    /// section at a time and keeps an edit only when it wins on test cases
    /// from your messages that it never read. The winner waits as a draft.
    /// With no skill, print what a run of each skill would learn from and
    /// cost. `lg refine run` follows a run.
    Improve {
        /// The skill to improve.
        name: Option<String>,
    },
    /// Print the metaskill: the guide that a task skill is written from
    /// (ADR `a-metaskill-writes-the-skill`), with the edits that the agent
    /// proposed. With `--write`, check the text of a file and write it as
    /// the metaskill. With `--accept` or `--decline`, decide an edit. A
    /// write or an accept moves the last version to the retired folder.
    /// With `--compare`, compare the shelf of skills with task skills on
    /// the kept eval cases; the metaskill prints the result.
    Metaskill {
        /// The file to write as the metaskill.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["accept", "decline", "compare"])]
        write: Option<PathBuf>,
        /// Compare the skill modes on the kept eval cases of every skill.
        #[arg(long, conflicts_with_all = ["accept", "decline"])]
        compare: bool,
        /// Accept the edit with this number. It needs a gain, or
        /// `--anyway`.
        #[arg(long, value_name = "EDIT", conflicts_with = "decline")]
        accept: Option<i64>,
        /// Accept the edit even with no gain.
        #[arg(long, requires = "accept")]
        anyway: bool,
        /// Decline the edit with this number.
        #[arg(long, value_name = "EDIT")]
        decline: Option<i64>,
    },
}

/// Sends one skills command of the owner, and prints its answer.
///
/// # Errors
///
/// Returns an error when a file does not read or the daemon is down.
async fn skills(socket: &Path, command: SkillsCommand) -> Result<bool> {
    match command {
        SkillsCommand::Cluster => ask(socket, &Request::SkillConsolidation).await,
        SkillsCommand::Shelf { days } => ask(socket, &Request::Shelf { days: Some(days) }).await,
        SkillsCommand::Vet { name, .. } => ask(socket, &Request::VetKept { name }).await,
        SkillsCommand::Cases {
            edit: Some(id),
            file: Some(file),
            ..
        } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            let case: littleguy_core::skill_gate::EvalCase = serde_json::from_str(&text)
                .with_context(|| format!("reading {}", file.display()))?;
            let request = Request::EditSessionCase {
                id,
                task: case.task,
                checks: case.checks,
            };
            ask(socket, &request).await
        }
        SkillsCommand::Cases { drop: Some(id), .. } => {
            ask(socket, &Request::DropSessionCase { id }).await
        }
        SkillsCommand::Cases { name, .. } => ask(socket, &Request::SessionCases { name }).await,
        SkillsCommand::Improve { name: Some(name) } => {
            ask(socket, &Request::ImproveSkill { name, key: None }).await
        }
        SkillsCommand::Improve { name: None } => {
            ask(socket, &Request::SkillImprovements { name: None }).await
        }
        SkillsCommand::Metaskill {
            write: Some(file), ..
        } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            let request = Request::SetMetaskill { text };
            change_metaskill(socket, &request, "the metaskill is written").await
        }
        SkillsCommand::Metaskill {
            accept: Some(id),
            anyway,
            ..
        } => {
            let request = Request::DecideMetaskillEdit {
                id,
                accept: true,
                anyway,
            };
            let done = format!("edit {id} is accepted, and the metaskill is written");
            change_metaskill(socket, &request, &done).await
        }
        SkillsCommand::Metaskill {
            decline: Some(id), ..
        } => {
            let request = Request::DecideMetaskillEdit {
                id,
                accept: false,
                anyway: false,
            };
            change_metaskill(socket, &request, &format!("edit {id} is declined")).await
        }
        SkillsCommand::Metaskill { compare: true, .. } => {
            let done = "the comparison of the skill modes is queued";
            change_metaskill(socket, &Request::CompareSkillModes, done).await
        }
        SkillsCommand::Metaskill { .. } => ask(socket, &Request::Metaskill).await,
    }
}

/// Sends one change of the metaskill, and prints `done` when the daemon
/// made it.
///
/// # Errors
///
/// Returns an error when the daemon is down.
async fn change_metaskill(socket: &Path, request: &Request, done: &str) -> Result<bool> {
    let response = client::send(socket, request).await?;
    let (text, ok) = client::render_metaskill_done(&response, done);
    out::line(&text)?;
    Ok(ok)
}

/// One saved script of the assistant (ADR 0046).
#[derive(Debug, Subcommand)]
enum ScriptCommand {
    /// Print a draft whole: its description and its code.
    Show {
        /// The draft id, from `lg scripts`.
        id: i64,
    },
    /// Print the draft, ask, and accept it. A tick may then run it.
    Accept {
        /// The draft id, from `lg scripts`.
        id: i64,
    },
    /// Decline the draft.
    Decline {
        /// The draft id, from `lg scripts`.
        id: i64,
    },
    /// Retire an accepted script, so it no longer runs.
    Retire {
        /// The script name, from `lg scripts`.
        name: String,
    },
}

/// Runs one `lg script` command. An accept prints the code and accepts
/// only on a `y`, with the digest of the draft that it printed.
async fn script(socket: &Path, command: ScriptCommand) -> Result<bool> {
    let id = match &command {
        ScriptCommand::Retire { name } => {
            return ask(
                socket,
                &Request::RetireScript {
                    name: name.clone(),
                    sha256: None,
                },
            )
            .await;
        }
        ScriptCommand::Decline { id } => {
            return ask(socket, &Request::DeclineScript { id: *id }).await;
        }
        ScriptCommand::Show { id } | ScriptCommand::Accept { id } => *id,
    };
    let listing = client::send(socket, &Request::Scripts).await?;
    let Response::Scripts { drafts, .. } = &listing else {
        let (text, _) = client::render(&listing);
        out::line(&text)?;
        return Ok(false);
    };
    let Some(found) = drafts.iter().find(|draft| draft.id == id) else {
        out::line(&format!(
            "error: no script draft {id} waits. Run `lg scripts`"
        ))?;
        return Ok(false);
    };
    out::line(&client::render_script_draft(found))?;
    if matches!(command, ScriptCommand::Show { .. }) {
        return Ok(true);
    }
    out::raw(&format!(
        "Accept script {}? A tick may then run it. [y/N] ",
        littleguy_core::code_text::text(&found.name)
    ))?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if !line.trim().eq_ignore_ascii_case("y") {
        out::line(&format!("draft {id} still waits"))?;
        return Ok(false);
    }
    // A flagged draft needs each flag named (ADR
    // `a-skill-is-vetted-for-its-use`).
    let flags = found
        .vet
        .as_ref()
        .map(|vet| vet.flags.clone())
        .unwrap_or_default();
    if !flags.is_empty() {
        out::raw(&format!(
            "The vet flagged {}. Type `accept flagged` to accept it all the same: ",
            flags.join(", ")
        ))?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if line.trim() != "accept flagged" {
            out::line(&format!("draft {id} still waits"))?;
            return Ok(false);
        }
    }
    let request = Request::AcceptScript {
        id,
        digest: found.digest.clone(),
        clear_flags: flags,
    };
    ask(socket, &request).await
}

/// The models that `lg serve` can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ModelChoice {
    /// The offline echo model. It needs no key and no network.
    Offline,
    /// Claude over the Messages API. It needs `ANTHROPIC_API_KEY`.
    Claude,
    /// OpenAI, or any server that speaks its API. It needs `OPENAI_API_KEY`
    /// and `--model-name`.
    #[value(name = "openai")]
    OpenAi,
    /// OpenRouter. It needs `OPENROUTER_API_KEY` and `--model-name`.
    #[value(name = "openrouter")]
    OpenRouter,
    /// Use a local `ChatGPT` plan connection and an explicit model name.
    #[value(name = "chatgpt-plan")]
    ChatgptPlan,
}

/// The values of `--reasoning`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum ReasoningChoice {
    /// No reasoning.
    None,
    /// The least that the model offers.
    Minimal,
    /// Little reasoning.
    Low,
    /// The middle.
    Medium,
    /// Much.
    High,
    /// More than `high`. Not every model has it.
    #[value(name = "xhigh")]
    XHigh,
    /// The most. Not every model has it.
    Max,
}

impl From<littleguy_core::ModelProvider> for ModelChoice {
    fn from(provider: littleguy_core::ModelProvider) -> Self {
        use littleguy_core::ModelProvider;
        match provider {
            ModelProvider::Offline => Self::Offline,
            ModelProvider::Claude => Self::Claude,
            ModelProvider::OpenAi => Self::OpenAi,
            ModelProvider::OpenRouter => Self::OpenRouter,
            ModelProvider::ChatgptPlan => Self::ChatgptPlan,
        }
    }
}

#[cfg(feature = "subthreads")]
impl From<ModelChoice> for littleguy_core::ModelProvider {
    fn from(choice: ModelChoice) -> Self {
        match choice {
            ModelChoice::Offline => Self::Offline,
            ModelChoice::Claude => Self::Claude,
            ModelChoice::OpenAi => Self::OpenAi,
            ModelChoice::OpenRouter => Self::OpenRouter,
            ModelChoice::ChatgptPlan => Self::ChatgptPlan,
        }
    }
}

#[cfg(feature = "subthreads")]
impl From<ReasoningChoice> for littleguy_core::ModelReasoning {
    fn from(choice: ReasoningChoice) -> Self {
        match choice {
            ReasoningChoice::None => Self::None,
            ReasoningChoice::Minimal => Self::Minimal,
            ReasoningChoice::Low => Self::Low,
            ReasoningChoice::Medium => Self::Medium,
            ReasoningChoice::High => Self::High,
            ReasoningChoice::XHigh => Self::XHigh,
            ReasoningChoice::Max => Self::Max,
        }
    }
}

impl From<littleguy_core::ModelReasoning> for ReasoningChoice {
    fn from(reasoning: littleguy_core::ModelReasoning) -> Self {
        use littleguy_core::ModelReasoning;
        match reasoning {
            ModelReasoning::None => Self::None,
            ModelReasoning::Minimal => Self::Minimal,
            ModelReasoning::Low => Self::Low,
            ModelReasoning::Medium => Self::Medium,
            ModelReasoning::High => Self::High,
            ModelReasoning::XHigh => Self::XHigh,
            ModelReasoning::Max => Self::Max,
        }
    }
}

#[cfg(any(feature = "claude", feature = "openai", feature = "chatgpt-plan"))]
impl From<ReasoningChoice> for littleguy_models::Reasoning {
    fn from(choice: ReasoningChoice) -> Self {
        match choice {
            ReasoningChoice::None => Self::None,
            ReasoningChoice::Minimal => Self::Minimal,
            ReasoningChoice::Low => Self::Low,
            ReasoningChoice::Medium => Self::Medium,
            ReasoningChoice::High => Self::High,
            ReasoningChoice::XHigh => Self::XHigh,
            ReasoningChoice::Max => Self::Max,
        }
    }
}

/// The values of `--prefix-cache-ttl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum CacheTtlChoice {
    /// Five minutes, the provider default.
    #[value(name = "5m")]
    FiveMinutes,
    /// One hour.
    #[value(name = "1h")]
    OneHour,
}

impl From<CacheTtlChoice> for littleguy_models::CacheTtl {
    fn from(choice: CacheTtlChoice) -> Self {
        match choice {
            CacheTtlChoice::FiveMinutes => Self::FiveMinutes,
            CacheTtlChoice::OneHour => Self::OneHour,
        }
    }
}

/// The variable that holds the Claude API key.
#[cfg(feature = "claude")]
const API_KEY_VAR: &str = "ANTHROPIC_API_KEY";

/// The variable that holds the Discord bot token.
const DISCORD_TOKEN_VAR: &str = "DISCORD_BOT_TOKEN";

/// The variable that holds the Slack bot token (`xoxb-`).
const SLACK_BOT_VAR: &str = "SLACK_BOT_TOKEN";

/// The variable that holds the Slack app-level token (`xapp-`), for Socket
/// Mode.
const SLACK_APP_VAR: &str = "SLACK_APP_TOKEN";

/// The variable that holds the signing secret of the Slack app, for the
/// Events API.
const SLACK_SECRET_VAR: &str = "SLACK_SIGNING_SECRET";

/// The directory of the raw Claude turns, next to the database.
#[cfg(feature = "claude")]
const TURN_DIR: &str = "claude-turns";

/// The arguments of `lg acp`.
#[cfg(feature = "acp")]
#[derive(Debug, clap::Args)]
// `LG_DB` names the database of `lg serve`. A fresh assistant never takes
// it, so it never lands in the conversation of the owner by accident.
#[command(mut_arg("db", |db| db.env(None::<&str>).help(
    "Not with `--run`: each session gets a fresh database in a private temp folder"
)))]
struct AcpArgs {
    /// Give each session of the editor a fresh assistant in this process,
    /// on a database of its own, as `lg run` opens one. It needs no `lg
    /// serve`. Without it, the bridge talks to the running `lg serve`.
    #[arg(long)]
    run: bool,
    /// The model and the config of a fresh assistant, as `lg run` takes
    /// them. Only `--run` reads them.
    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Debug, Clone, clap::Args)]
struct ServeArgs {
    /// The config file. Defaults to `<config home>/littleguy/lg.toml`.
    #[arg(long, env = "LG_CONFIG")]
    config: Option<PathBuf>,
    /// The database. Defaults to `<data home>/littleguy/lg.db`.
    #[arg(long, env = "LG_DB")]
    db: Option<PathBuf>,
    /// The model of the assistant.
    #[arg(long, env = "LG_MODEL", value_enum, default_value = "offline")]
    model: ModelChoice,
    /// The model to ask. Claude defaults to `claude-opus-5-5`. OpenAI and
    /// OpenRouter have no default. OpenRouter names take a vendor prefix,
    /// such as `<vendor>/<model>`.
    #[arg(long, env = "LG_MODEL_NAME", alias = "claude-model")]
    model_name: Option<String>,
    /// The model of the reviewer of `[sandbox] approve = "auto"`, on the
    /// provider of `--model`. Defaults to the model of the assistant. A
    /// small, fast model fits: it answers one short judgment per call.
    #[cfg(feature = "auto-approve")]
    #[arg(long, env = "LG_REVIEWER_MODEL_NAME")]
    reviewer_model_name: Option<String>,
    /// The model of the members of `[council]`, on the provider of
    /// `--model`. Defaults to the model of the assistant. A small model
    /// fits: each member answers one short JSON vote (ADR 0057).
    #[cfg(feature = "council")]
    #[arg(long, env = "LG_COUNCIL_MODEL_NAME")]
    council_model_name: Option<String>,
    /// The model of each heartbeat tick, reflection and memory pass, on
    /// the provider of `--model`. Defaults to the model of the assistant.
    /// A small, cheap model fits: no person waits for a tick. A chat, the
    /// brief and a booked wake keep `--model-name` (ADR
    /// `a-tick-runs-on-a-cheaper-model`).
    #[cfg(feature = "tick-model")]
    #[arg(long, env = "LG_TICK_MODEL_NAME")]
    tick_model_name: Option<String>,
    /// How hard the model of `--tick-model-name` thinks, with the values
    /// of `--reasoning`. Defaults to the tick model's own: `--reasoning`
    /// sets the main model only.
    #[cfg(feature = "tick-model")]
    #[arg(long, env = "LG_TICK_REASONING", value_enum)]
    tick_reasoning: Option<ReasoningChoice>,
    /// The base URL of an OpenAI-compatible server, such as a local one.
    /// Defaults to the provider's own.
    #[arg(long, env = "LG_BASE_URL", value_parser = empty_vars::key_route)]
    base_url: Option<String>,
    /// The base URL of a relay that serves each provider under its name,
    /// such as `<relay>/openrouter/v1`. zerg is one. A side thread on
    /// another provider than the main chat goes through it (ADR
    /// `a-thread-picks-its-model`).
    #[arg(long, env = "LG_MODEL_RELAY", value_parser = empty_vars::key_route)]
    model_relay: Option<String>,
    /// How hard a reasoning model thinks before it answers. The offline
    /// model takes none, and Claude takes `low` and up. Hidden reasoning is
    /// output, so less of it answers sooner. Defaults to the model's own.
    #[arg(long, env = "LG_REASONING", value_enum)]
    reasoning: Option<ReasoningChoice>,
    /// How long Claude keeps the frozen system prompt in its cache, direct
    /// or on OpenRouter. An hour costs more to write and fits an owner who
    /// answers minutes apart. Defaults to `1h`.
    #[arg(long, env = "LG_PREFIX_CACHE_TTL", value_enum)]
    prefix_cache_ttl: Option<CacheTtlChoice>,
    /// The Messages API endpoint. For tests.
    #[arg(long, env = "LG_CLAUDE_ENDPOINT", hide = true, value_parser = empty_vars::key_route)]
    claude_endpoint: Option<String>,
    /// The Discord REST base URL. For tests.
    #[arg(long, env = "LG_DISCORD_API", hide = true)]
    discord_api: Option<String>,
    /// The Discord gateway URL. For tests.
    #[arg(long, env = "LG_DISCORD_GATEWAY", hide = true)]
    discord_gateway: Option<String>,
    /// The Slack Web API base URL. For tests.
    #[arg(long, env = "LG_SLACK_API", hide = true)]
    slack_api: Option<String>,
    /// Append one line per offline model call to this file. For tests.
    #[arg(long, env = "LG_OFFLINE_CALL_LOG", hide = true)]
    offline_call_log: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
struct ChatArgs {
    /// The message.
    text: String,
    /// The message id. A retry with the same id delivers the message once.
    /// The id takes at most 121 bytes.
    #[arg(long)]
    message_id: Option<String>,
    /// The number of a side thread that gets the message, from `lg
    /// threads`. Without it, the main chat gets the message.
    #[arg(long)]
    thread: Option<littleguy_core::SubthreadId>,
}

/// Reads the config: the text of `LG_CONFIG_TOML`, `--config` or the
/// default file. It writes no file. When the config names no owner, the
/// owner is `$USER`. With no config, each other key takes its default too.
fn load_config(explicit: Option<&Path>, env: &Env) -> Result<Config> {
    let user = env.user.as_deref();
    if let Some(config) = env.text_config(explicit, user)? {
        return Ok(config);
    }
    if let Some(path) = explicit {
        return Ok(Config::load_with_owner(path, user)?);
    }
    let path = env.config()?;
    if path.exists() {
        return Ok(Config::load_with_owner(&path, user)?);
    }
    Ok(Config::parse_with_owner("", user)?)
}

/// The config folder of `lg serve`, absolute. For the text of
/// `LG_CONFIG_TOML`, it is the data folder (issue #163). Else it is the
/// folder of the explicit file, or of the default file.
fn config_folder(explicit: Option<&Path>, env: &Env) -> Option<PathBuf> {
    let folder = if env.config_text.is_some() {
        env.data().ok()
    } else {
        explicit
            .map(Path::to_path_buf)
            .or_else(|| env.config().ok())
            .and_then(|file| file.parent().map(Path::to_path_buf))
    };
    folder.map(|folder| paths::absolute_folder(&folder))
}

/// The config of `lg serve`, with its folders expanded from `folder` (ADR
/// `folders-the-config-names`). A reload expands the folders from the same
/// folder and the same `HOME`.
fn serve_config(explicit: Option<&Path>, env: &Env, folder: Option<&Path>) -> Result<Config> {
    let mut config = load_config(explicit, env)?;
    config.expand_folders(folder, env.home.as_deref())?;
    Ok(config)
}

/// The config file that a reload reads. For the text of `LG_CONFIG_TOML`,
/// it is the file beside `db`. Else it is the explicit file, or the default
/// path, even before it exists.
fn config_file(explicit: Option<&Path>, env: &Env, db: &Path) -> Option<PathBuf> {
    if env.config_text.is_some() {
        return Some(paths::env_config_file(db));
    }
    explicit
        .map(Path::to_path_buf)
        .or_else(|| env.config().ok())
}

/// The model that `args` names. `key` reads one environment variable.
/// The raw Claude turns live next to `db`, so a restart replays each
/// thinking block.
fn build_model(
    args: &ServeArgs,
    db: &Path,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Arc<dyn AgentModel>> {
    let provider = provider_word(args.model);
    // Each model call gets a span and its metrics (ADR `opentelemetry`).
    build_bare_model(args, db, key).map(|model| telemetry::SpannedModel::wrap(model, provider))
}

/// The name of the provider of `model`, in a span and in the path of a
/// relay.
const fn provider_word(model: ModelChoice) -> &'static str {
    match model {
        ModelChoice::Offline => "offline",
        ModelChoice::Claude => "anthropic",
        ModelChoice::OpenAi => "openai",
        ModelChoice::OpenRouter => "openrouter",
        ModelChoice::ChatgptPlan => "chatgpt-plan",
    }
}

/// The model that `args` names, with no span.
fn build_bare_model(
    args: &ServeArgs,
    db: &Path,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Arc<dyn AgentModel>> {
    #[cfg(any(feature = "claude", feature = "openai"))]
    let key_of = |var: &str, model: &str| {
        key(var)
            .filter(|key| !key.trim().is_empty())
            .with_context(|| {
                format!("set {var} to use provider {model} ([model] provider, --model or LG_MODEL)")
            })
    };
    #[cfg(not(any(feature = "claude", feature = "openai")))]
    let _ = (&key, db);
    #[cfg(not(feature = "claude"))]
    let _ = db;
    if let Some(why) = refused_reasoning(args.model, args.reasoning) {
        anyhow::bail!("reasoning ([model] reasoning, --reasoning or LG_REASONING) {why}");
    }
    Ok(match args.model {
        ModelChoice::ChatgptPlan => chatgpt_plan_model(args, &key)?,
        ModelChoice::Offline => Arc::new(
            args.offline_call_log
                .clone()
                .map_or_else(OfflineModel::new, OfflineModel::with_call_log),
        ),
        #[cfg(not(feature = "claude"))]
        ModelChoice::Claude => anyhow::bail!(features::missing(
            "provider claude ([model] provider, --model or LG_MODEL)",
            "claude"
        )),
        #[cfg(not(feature = "openai"))]
        ModelChoice::OpenAi => anyhow::bail!(features::missing(
            "provider openai ([model] provider, --model or LG_MODEL)",
            "openai"
        )),
        #[cfg(not(feature = "openai"))]
        ModelChoice::OpenRouter => {
            anyhow::bail!(features::missing(
                "provider openrouter ([model] provider, --model or LG_MODEL)",
                "openai"
            ))
        }
        #[cfg(feature = "claude")]
        ModelChoice::Claude => {
            let turns = db.parent().unwrap_or_else(|| Path::new(".")).join(TURN_DIR);
            let mut model = ClaudeModel::new(key_of(API_KEY_VAR, "claude")?)
                .turn_dir(turns)
                .prefix_ttl(prefix_ttl(args));
            if let Some(name) = &args.model_name {
                model = model.model(name);
            }
            if let Some(endpoint) = &args.claude_endpoint {
                model = model.endpoint(endpoint);
            }
            if let Some(effort) = args.reasoning {
                model = model.reasoning(effort.into());
            }
            Arc::new(model)
        }
        #[cfg(feature = "openai")]
        ModelChoice::OpenAi | ModelChoice::OpenRouter => {
            let (provider, label) = if args.model == ModelChoice::OpenAi {
                (Provider::OpenAi, "openai")
            } else {
                (Provider::OpenRouter, "openrouter")
            };
            let api_key = key_of(provider.key_var(), label)?;
            let name = args.model_name.as_deref().with_context(|| {
                format!(
                    "provider {label} needs a model name: set [model] name, --model-name or \
                     LG_MODEL_NAME"
                )
            })?;
            // The `:batch` name answers 404 on the live endpoint, so the
            // model calls the base name (ADR `unhurried-turns-go-by-batch`).
            if provider == Provider::OpenRouter
                && name.ends_with(littleguy_models::openai::BATCH_SUFFIX)
            {
                tracing::warn!(
                    model = name,
                    "a `:batch` model name answers 404 live, so lg calls the base model. \
                     Set [model] batch = \"unattended\" for the batch price"
                );
            }
            let mut model = OpenAiModel::new(provider, api_key, name).prefix_ttl(prefix_ttl(args));
            if let Some(base_url) = &args.base_url {
                model = model.base_url(base_url);
            }
            if let Some(effort) = args.reasoning {
                model = model.reasoning(effort.into());
            }
            Arc::new(model)
        }
    })
}

/// Why `model` does not take the effort `reasoning`, or `None` when it may.
/// The offline model has no reasoning. The thinking of a current Claude has
/// no off switch, and its lowest level is `low`.
const fn refused_reasoning(
    model: ModelChoice,
    reasoning: Option<ReasoningChoice>,
) -> Option<&'static str> {
    match (model, reasoning) {
        (ModelChoice::Offline, Some(_)) => Some("does not work with provider offline"),
        (ModelChoice::Claude, Some(ReasoningChoice::None | ReasoningChoice::Minimal)) => {
            Some("starts at low for provider claude: its thinking has no off switch")
        }
        _ => None,
    }
}

/// The plan model. With `--base-url`, a relay such as zerg holds the
/// grant, and `lg` sends it the token in `LG_CHATGPT_PLAN_TOKEN`. Without
/// one, `lg` uses the session of `lg chatgpt-login` on this host.
#[cfg(feature = "chatgpt-plan")]
fn chatgpt_plan_model(
    args: &ServeArgs,
    key: &dyn Fn(&str) -> Option<String>,
) -> Result<Arc<dyn AgentModel>> {
    use littleguy_models::chatgpt_plan::PlanModel;
    let name = args
        .model_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .context("--model chatgpt-plan needs --model-name; see lg chatgpt-models")?;
    let grant = plan_grant(args.base_url.as_deref(), key)?;
    grant.require_connection()?;
    let mut model = PlanModel::new(grant, name);
    if let Some(effort) = args.reasoning {
        model = model.reasoning(effort.into());
    }
    Ok(Arc::new(model))
}

/// The plan grant: a relay at `base` when one is named, else the local
/// session.
#[cfg(feature = "chatgpt-plan")]
fn plan_grant(
    base: Option<&str>,
    key: &dyn Fn(&str) -> Option<String>,
) -> Result<littleguy_models::chatgpt_plan::Grant> {
    use littleguy_models::chatgpt_plan::{Grant, RELAY_TOKEN_VAR, Session};
    let Some(base) = base else {
        return Ok(Grant::Local(Session::local()?));
    };
    let token = key(RELAY_TOKEN_VAR)
        .filter(|token| !token.trim().is_empty())
        .with_context(|| {
            format!(
                "--model chatgpt-plan with a base URL calls a relay that holds the plan, such \
                 as zerg: set {RELAY_TOKEN_VAR}"
            )
        })?;
    Ok(Grant::relay(base, &token)?)
}

#[cfg(not(feature = "chatgpt-plan"))]
fn chatgpt_plan_model(
    _args: &ServeArgs,
    _key: &dyn Fn(&str) -> Option<String>,
) -> Result<Arc<dyn AgentModel>> {
    anyhow::bail!("--model chatgpt-plan requires the chatgpt-plan feature")
}

/// The cache life of Tier 0 that `args` asks for, or an hour.
#[cfg(any(feature = "claude", feature = "openai"))]
fn prefix_ttl(args: &ServeArgs) -> littleguy_models::CacheTtl {
    args.prefix_cache_ttl.map(Into::into).unwrap_or_default()
}

/// The model `name`, when set: the provider of the assistant with another
/// model name. `setting` names the setting in an error.
#[cfg(any(
    feature = "auto-approve",
    feature = "council",
    feature = "skills",
    all(feature = "research", feature = "aletheia")
))]
fn build_side_model(
    args: &ServeArgs,
    name: Option<&String>,
    setting: &'static str,
    db: &Path,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Option<Arc<dyn AgentModel>>> {
    let Some(name) = name else {
        return Ok(None);
    };
    let side = ServeArgs {
        model_name: Some(name.clone()),
        // `--reasoning` fits the main model. A side model answers one
        // short judgment, so it thinks as its model does by default.
        reasoning: None,
        ..args.clone()
    };
    build_model(&side, db, key).map(Some).context(setting)
}

/// The model of the reviewer, when `args` names one (ADR 0037).
#[cfg(feature = "auto-approve")]
fn build_reviewer(
    args: &ServeArgs,
    db: &Path,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Option<Arc<dyn AgentModel>>> {
    build_side_model(
        args,
        args.reviewer_model_name.as_ref(),
        "[model] reviewer_name or --reviewer-model-name",
        db,
        key,
    )
}

/// The model of the council members, when `args` names one (ADR 0057).
#[cfg(feature = "council")]
fn build_council(
    args: &ServeArgs,
    db: &Path,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Option<Arc<dyn AgentModel>>> {
    build_side_model(
        args,
        args.council_model_name.as_ref(),
        "[model] council_name or --council-model-name",
        db,
        key,
    )
}

/// The model of each heartbeat tick, reflection and memory pass, when
/// `args` names one (ADR `a-tick-runs-on-a-cheaper-model`).
#[cfg(feature = "tick-model")]
fn build_tick(
    args: &ServeArgs,
    db: &Path,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Option<Arc<dyn AgentModel>>> {
    if args.tick_reasoning.is_some() {
        // An effort that applies to nothing would go by unseen.
        if args.tick_model_name.is_none() {
            anyhow::bail!(
                "tick reasoning ([model] tick_reasoning, --tick-reasoning or \
                 LG_TICK_REASONING) needs a tick model: set [model] tick_name"
            );
        }
        if let Some(why) = refused_reasoning(args.model, args.tick_reasoning) {
            anyhow::bail!(
                "tick reasoning ([model] tick_reasoning, --tick-reasoning or \
                 LG_TICK_REASONING) {why}"
            );
        }
    }
    let Some(name) = &args.tick_model_name else {
        return Ok(None);
    };
    let tick = ServeArgs {
        model_name: Some(name.clone()),
        reasoning: args.tick_reasoning,
        ..args.clone()
    };
    build_model(&tick, db, key)
        .map(Some)
        .context("[model] tick_name or --tick-model-name")
}

/// The plan of the batch model, when `[model] batch = "unattended"` (ADR
/// `unhurried-turns-go-by-batch`). Only OpenRouter has the batch API that
/// lg speaks, so another provider fails the start.
#[cfg(feature = "batch")]
fn build_batch(
    args: &ServeArgs,
    config: &littleguy_core::Config,
    key: impl Fn(&str) -> Option<String>,
) -> Result<Option<batch::Plan>> {
    if !config.model.batches() {
        return Ok(None);
    }
    if args.model != ModelChoice::OpenRouter {
        anyhow::bail!(
            "[model] batch = \"unattended\" needs provider = \"openrouter\": only OpenRouter has the batch API that lg speaks"
        );
    }
    let provider = Provider::OpenRouter;
    let api_key = live_key(&key);
    if api_key.is_empty() {
        anyhow::bail!("set {} to batch with OpenRouter", provider.key_var());
    }
    // With a tick model, the batches name it (ADR
    // `a-tick-runs-on-a-cheaper-model`).
    let tick = tick_model(args);
    let main = args
        .model_name
        .as_deref()
        .context("[model] batch needs a model name")?;
    // The model `name` on OpenRouter, with its effort. The main model
    // thinks as `--reasoning` says, and the tick model as
    // `--tick-reasoning` says. A council model thinks as its model does
    // by default, as `build_side_model` does.
    let router = |name: &str, effort: Option<ReasoningChoice>| {
        let mut model =
            OpenAiModel::new(provider, live_key(&key), name).prefix_ttl(prefix_ttl(args));
        if let Some(base_url) = &args.base_url {
            model = model.base_url(base_url);
        }
        if let Some(effort) = effort {
            model = model.reasoning(effort.into());
        }
        model
    };
    let (name, effort) = tick.unwrap_or((main, args.reasoning));
    let live = router(name, effort);
    // The council keeps the main model when no `council_name` names
    // another. The tick model never votes, since it only saves on
    // the unattended work.
    #[cfg(feature = "council")]
    let council = match (args.council_model_name.as_deref(), tick) {
        (Some(name), _) => Some(router(name, None)),
        (None, Some(_)) => Some(router(main, args.reasoning)),
        (None, None) => None,
    };
    #[cfg(not(feature = "council"))]
    let council = None;
    let minutes = littleguy_core::batch_wait::wait_minutes(
        config.model.batch_wait_minutes,
        config.heartbeat.as_ref().map(|beat| beat.every_minutes),
    );
    tracing::info!(model = name, minutes, "unattended calls go by batch");
    Ok(Some(batch::Plan {
        live,
        council,
        minutes,
    }))
}

/// The tick model of `args` and its effort, when `args` names one (ADR
/// `a-tick-runs-on-a-cheaper-model`).
#[cfg(all(feature = "batch", feature = "tick-model"))]
fn tick_model(args: &ServeArgs) -> Option<(&str, Option<ReasoningChoice>)> {
    args.tick_model_name
        .as_deref()
        .map(|name| (name, args.tick_reasoning))
}

/// No tick model: this build has no `tick-model` feature.
#[cfg(all(feature = "batch", not(feature = "tick-model")))]
const fn tick_model(_args: &ServeArgs) -> Option<(&str, Option<ReasoningChoice>)> {
    None
}

/// The OpenRouter key that `key` reads, or an empty one.
#[cfg(feature = "batch")]
fn live_key(key: &impl Fn(&str) -> Option<String>) -> String {
    key(Provider::OpenRouter.key_var())
        .filter(|key| !key.trim().is_empty())
        .unwrap_or_default()
}

/// The Discord link, when `key` holds a bot token.
#[cfg(feature = "discord")]
fn discord_link(
    args: &ServeArgs,
    key: impl Fn(&str) -> Option<String>,
) -> Option<daemon::DiscordLink> {
    let token = key(DISCORD_TOKEN_VAR).filter(|token| !token.trim().is_empty())?;
    let base = args
        .discord_api
        .clone()
        .unwrap_or_else(|| String::from(discord::API_BASE));
    Some(daemon::DiscordLink {
        rest: DiscordRest::new(base, token.clone()),
        token,
        gateway_url: args
            .discord_gateway
            .clone()
            .unwrap_or_else(|| String::from(discord::GATEWAY)),
    })
}

/// The Slack link of `key`. The bot token with the app token is Socket
/// Mode. The bot token with the signing secret is the Events API, which
/// needs the hooks. A part alone is a mistake, so the log says what is
/// missing.
///
/// # Errors
///
/// Returns an error when `key` holds both the app token and the signing
/// secret, since lg cannot tell which mode the owner wants.
#[cfg(feature = "slack")]
fn slack_link(
    args: &ServeArgs,
    key: impl Fn(&str) -> Option<String>,
    hooks: bool,
) -> Result<Option<daemon::SlackLink>> {
    let token = |var| key(var).filter(|token: &String| !token.trim().is_empty());
    let secret = key(SLACK_SECRET_VAR).and_then(littleguy_channels::SigningSecret::new);
    let base = || {
        args.slack_api
            .clone()
            .unwrap_or_else(|| String::from(slack::API_BASE))
    };
    match (token(SLACK_BOT_VAR), token(SLACK_APP_VAR), secret) {
        (_, Some(_), Some(_)) => anyhow::bail!(
            "set {SLACK_APP_VAR} for Socket Mode or {SLACK_SECRET_VAR} for the Events API, not both"
        ),
        (Some(bot), Some(app), None) => Ok(Some(daemon::SlackLink::Socket(SlackApi::new(
            base(),
            bot,
            app,
        )))),
        (Some(bot), None, Some(secret)) if hooks => Ok(Some(daemon::SlackLink::Events {
            api: SlackApi::web_only(base(), bot),
            secret,
        })),
        (Some(_), None, Some(_)) => {
            tracing::warn!(
                "{SLACK_SECRET_VAR} needs a [hooks] section for the Events API: Slack stays off"
            );
            Ok(None)
        }
        (None, None, None) => Ok(None),
        (Some(_), None, None) => {
            tracing::warn!(
                "{SLACK_BOT_VAR} is set without {SLACK_APP_VAR} or {SLACK_SECRET_VAR}: Slack stays off"
            );
            Ok(None)
        }
        (None, _, _) => {
            tracing::warn!("Slack is set up without {SLACK_BOT_VAR}: Slack stays off");
            Ok(None)
        }
    }
}

/// The chat links of `args`. A token of a service that this build leaves
/// out turns nothing on, and the log says so. `hooks` says whether the
/// hooks serve.
///
/// # Errors
///
/// Returns an error when the Slack variables ask for two modes at once.
fn links(
    args: &ServeArgs,
    key: impl Fn(&str) -> Option<String>,
    hooks: bool,
    relay: Option<&littleguy_core::ChatRelayConfig>,
) -> Result<daemon::Links> {
    if let Some(relay) = relay {
        return relay_links(relay, key);
    }
    let unbuilt = [
        (DISCORD_TOKEN_VAR, "discord"),
        (SLACK_BOT_VAR, "slack"),
        (SLACK_APP_VAR, "slack"),
        (SLACK_SECRET_VAR, "slack"),
    ];
    for (var, feature) in unbuilt {
        if !features::has(feature) && key(var).is_some_and(|token| !token.trim().is_empty()) {
            tracing::warn!("{var} is set, but this lg is built without the `{feature}` feature");
        }
    }
    #[cfg(not(any(feature = "discord", feature = "slack")))]
    let _ = args;
    #[cfg(not(feature = "slack"))]
    let _ = hooks;
    Ok(daemon::Links {
        #[cfg(feature = "discord")]
        discord: discord_link(args, &key),
        #[cfg(feature = "slack")]
        slack: slack_link(args, &key, hooks)?,
        #[cfg(feature = "chat-relay")]
        relay: None,
    })
}

/// The variables of a native Discord or Slack bot.
const NATIVE_CHAT_VARS: [&str; 4] = [
    DISCORD_TOKEN_VAR,
    SLACK_BOT_VAR,
    SLACK_APP_VAR,
    SLACK_SECRET_VAR,
];

/// The links of `[chat_relay]`: both services through zerg, and no native
/// bot (ADR `chat-through-zerg`).
///
/// # Errors
///
/// Returns an error when a native bot variable is set too, since lg cannot
/// tell which bot the owner wants, or when the bearer variable is unset.
fn relay_links(
    relay: &littleguy_core::ChatRelayConfig,
    key: impl Fn(&str) -> Option<String>,
) -> Result<daemon::Links> {
    let set = |var: &str| key(var).filter(|value| !value.trim().is_empty());
    if let Some(var) = NATIVE_CHAT_VARS.into_iter().find(|var| set(var).is_some()) {
        anyhow::bail!(
            "[chat_relay] runs Discord and Slack through zerg, and {var} asks for a native bot: \
             unset {var}, or remove [chat_relay]"
        );
    }
    let bearer = set(&relay.bearer_env).with_context(|| {
        format!(
            "[chat_relay] needs its bearer token: set {}",
            relay.bearer_env
        )
    })?;
    #[cfg(feature = "chat-relay")]
    return Ok(daemon::Links::default()
        .with_relay(littleguy_channels::RelayApi::new(relay.url.clone(), bearer)));
    #[cfg(not(feature = "chat-relay"))]
    {
        let _ = bearer;
        Ok(daemon::Links::default())
    }
}

/// The API link on every San Mateo integration of `config`. The `[api]`
/// section picks the ones that get tools at each reload.
#[cfg(feature = "api")]
fn api_link(config: &Config, connections: Option<&oauth::Connections>) -> Option<tools::ApiLink> {
    let (started, section) = connections.zip(config.san_mateo.as_ref())?;
    let keys: Vec<String> = section.integrations.iter().map(|i| i.key.clone()).collect();
    let (proxy, integrations) = started.api(&keys);
    Some((
        Arc::new(proxy) as Arc<dyn littleguy_tools::api::ProviderApi>,
        integrations,
    ))
}

/// Starts San Mateo for the `[san_mateo]` section of `config`, if any.
/// Its ring comes from the environment, and each client secret from
/// `keys`. With durability, its store is in the `tenant` database.
#[cfg(feature = "oauth")]
async fn connections(
    config: &Config,
    db: &Path,
    tenant: Option<&Path>,
    keys: &house_keys::HouseKeys,
) -> Result<Option<oauth::Connections>> {
    let Some(section) = &config.san_mateo else {
        return Ok(None);
    };
    if section.remote.is_some() {
        // The remote keeps the tokens, so lg needs no sealing key.
        let started = oauth::Connections::start_remote(
            section,
            config.owner.as_str(),
            |var| keys.get(var),
            oauth::Hooks::default(),
        )
        .await?;
        return Ok(Some(started));
    }
    let ring = house_keys::ring(house_keys::process_env().as_ref())?.with_context(|| {
        format!(
            "set {}, 32 random bytes in base64, to keep OAuth connections",
            oauth::KEY_VAR
        )
    })?;
    let started = oauth::Connections::start(
        section,
        config.owner.as_str(),
        db,
        tenant,
        ring,
        |var| keys.get(var),
        oauth::Hooks::default(),
    )
    .await?;
    Ok(Some(started))
}

/// Starts the camel routes of `config` on `mapper`, if `config` has any.
#[cfg(feature = "camel")]
async fn camel(
    config: &Config,
    mapper: camel::Mapper,
    db: &Path,
    asker: camel::Asker,
) -> Result<Option<camel::Camel>> {
    if config.camel.is_empty() {
        return Ok(None);
    }
    Ok(Some(camel::Camel::start(mapper, db, asker).await?))
}

/// The bearer tokens of the hooks, from the house keys that the config
/// names: the tick token, and the owner hook token when `owner_token_env`
/// names one (M5.6).
fn hook_tokens(config: &Config, keys: &house_keys::HouseKeys) -> Result<HookTokens> {
    let Some(hooks) = config.hooks.as_ref() else {
        return Ok(HookTokens::default());
    };
    let tick = web::HookToken::new(&hooks.token_env, keys.get(&hooks.token_env))?;
    let owner = hooks
        .owner_token_env
        .as_ref()
        .map(|var| web::HookToken::new(var, keys.get(var)))
        .transpose()?;
    Ok(HookTokens {
        tick: Some(tick),
        owner,
    })
}

/// The bearer tokens of the hooks.
#[derive(Default)]
struct HookTokens {
    tick: Option<web::HookToken>,
    owner: Option<web::HookToken>,
}

/// The daemon with its config file, which it watches and `lg reload`
/// reads, and the folders in the config folder (see
/// [`with_config_folder`]). The config folder is `folder`, else the folder
/// of the file. `default_owner` is the owner when the file names none.
fn with_config_file(
    daemon: daemon::Daemon,
    file: Option<PathBuf>,
    folder: Option<&Path>,
    default_owner: Option<String>,
) -> daemon::Daemon {
    let Some(file) = file else {
        return daemon;
    };
    let folder = folder
        .map(Path::to_path_buf)
        .or_else(|| file.parent().map(paths::absolute_folder));
    let daemon = daemon.with_config_file(file, default_owner);
    match folder {
        Some(folder) => with_config_folder(daemon, &folder),
        None => daemon,
    }
}

/// The daemon with the folders beside a config file in `folder`: the
/// folder that a reload expands, the skills and scripts folders, unless
/// `[skills]` or `[scripts]` names one, the base of a relative
/// `[projects] dir`, and the base of the build sweep. It arms no watcher,
/// so `lg run` uses it too.
fn with_config_folder(daemon: daemon::Daemon, folder: &Path) -> daemon::Daemon {
    let daemon = daemon.with_config_dir(folder.to_path_buf());
    #[cfg(feature = "projects")]
    let daemon = daemon.with_projects_base(folder.to_path_buf());
    #[cfg(feature = "skills")]
    let daemon = daemon.with_skills_dir(folder.join("skills"));
    #[cfg(feature = "scripts")]
    let daemon = daemon.with_scripts_dir(folder.join("scripts"));
    daemon
}

/// Whether `links` run both chat services through the relay of zerg.
const fn relayed(links: &daemon::Links) -> bool {
    #[cfg(feature = "chat-relay")]
    let relayed = links.relay.is_some();
    #[cfg(not(feature = "chat-relay"))]
    let relayed = {
        let _ = links;
        false
    };
    relayed
}

/// The Slack hook of the Events API, when `links` holds that mode.
#[cfg(feature = "slack")]
fn slack_hook(
    links: &daemon::Links,
    daemon: &daemon::Daemon,
    handle: &daemon::Handle,
) -> Option<web::SlackHook> {
    match &links.slack {
        Some(daemon::SlackLink::Events { api, secret }) => Some(web::SlackHook::new(
            secret,
            daemon.slack_inbox(api.clone(), handle),
        )),
        _ => None,
    }
}

/// The Google API of the owner, when San Mateo started and `[google]` names
/// an integration.
#[cfg(feature = "google")]
fn google_api(
    config: &littleguy_core::Config,
    connections: Option<&oauth::Connections>,
) -> Option<Arc<dyn littleguy_tools::google::GoogleApi>> {
    connections
        .zip(config.google.as_ref())
        .map(|(started, google)| {
            Arc::new(started.google(&google.integration))
                as Arc<dyn littleguy_tools::google::GoogleApi>
        })
}

/// The AletheiaDB store of the memory, when `config` keeps its memory
/// there. It opens before the daemon, so the first start moves `memory.db`
/// into it before any op runs (ADR 0047).
///
/// A store that does not open does not stop lg. The second value says
/// why, and the daemon serves with the memory off: chats, tools and pages
/// work, the directory stays as it is, and a restart tries again (ADR
/// `a-memory-that-does-not-open`).
#[cfg(feature = "aletheia")]
async fn open_memory(
    config: &littleguy_core::Config,
    db: &Path,
    keys: &house_keys::HouseKeys,
    durable: Option<&HostDurability>,
) -> (
    Option<Arc<littleguy_stores::aletheia::AletheiaStores>>,
    Option<String>,
) {
    if !config.memory.enabled || memory::backend(config) != littleguy_core::MemoryBackend::Aletheia
    {
        return (None, None);
    }
    // A stuck open must not hold the start for good (ADR
    // `a-stuck-start-says-so`).
    let dirs = memory_dirs(config, db);
    let opened = start_steps::bounded(
        start_steps::MEMORY_LIMIT,
        || !web::moves(&dirs).is_empty(),
        Box::pin(open_aletheia(config, db, keys, durable)),
    )
    .await
    .unwrap_or_else(|| {
        Err(anyhow::anyhow!(
            "the open did not end in {}. A restart tries again",
            start_steps::age_text(start_steps::MEMORY_LIMIT)
        ))
    });
    let stores = match opened {
        Ok(stores) => stores,
        Err(error) => {
            let why = format!("{error:#}");
            tracing::error!(
                error = %why,
                "the memory does not open: lg serves with the memory off, and the directory stays as it is"
            );
            return (None, Some(why));
        }
    };
    #[cfg(feature = "notes")]
    if config.tools.files {
        reconcile_notes(&stores, config, db, durable).await;
    }
    (Some(stores), None)
}

/// Opens the AletheiaDB store: on the memory fleet of the durable files,
/// or beside `db` (ADR `aletheiadb-memory-is-durable`).
#[cfg(all(feature = "aletheia", feature = "durability"))]
async fn open_aletheia(
    config: &littleguy_core::Config,
    db: &Path,
    keys: &house_keys::HouseKeys,
    durable: Option<&HostDurability>,
) -> Result<Arc<littleguy_stores::aletheia::AletheiaStores>> {
    let key = |name: &str| keys.get(name);
    match durable {
        Some(host) => {
            memory::open_aletheia_durable(&host.durability, db, &config.memory, key).await
        }
        None => memory::open_aletheia(db, &config.memory, key).await,
    }
}

/// Opens the AletheiaDB store beside `db`. A build without `durability`
/// has no durable files.
#[cfg(all(feature = "aletheia", not(feature = "durability")))]
async fn open_aletheia(
    config: &littleguy_core::Config,
    db: &Path,
    keys: &house_keys::HouseKeys,
    _durable: Option<&HostDurability>,
) -> Result<Arc<littleguy_stores::aletheia::AletheiaStores>> {
    memory::open_aletheia(db, &config.memory, |name| keys.get(name)).await
}

/// Brings the note mirror level with `memory.db`, or with the tenant database
/// of `durable` (ADR 0050). It runs before the daemon starts, so no note tool
/// writes while it compares the stores. A failure only logs: the notes stay
/// in their database, and the next start tries again.
#[cfg(all(feature = "aletheia", feature = "notes"))]
async fn reconcile_notes(
    stores: &Arc<littleguy_stores::aletheia::AletheiaStores>,
    config: &littleguy_core::Config,
    db: &Path,
    durable: Option<&HostDurability>,
) {
    let mirror = notes::AletheiaNotes::new(stores, config.owner.as_str());
    let (tenant, _) = tenant_files(durable);
    let record = match memory::open(db, tenant.as_deref()) {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(%error, "the note mirror waits for the next start");
            return;
        }
    };
    match mirror.reconcile(&record).await {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "the note mirror caught up with the notes"),
        Err(error) => tracing::warn!(%error, "the note mirror waits for the next start"),
    }
}

/// One owner, ready to run: its daemon and what its loop takes.
struct Started {
    daemon: daemon::Daemon,
    listener: local::Listener,
    links: daemon::Links,
    camel: Option<camel::Camel>,
    jobs: daemon::Jobs,
}

/// What the host owner adds to the app: the hooks and the Slack hook.
#[derive(Default)]
struct HostParts {
    hooks: Option<web::HookToken>,
    owner_hook: Option<web::HookToken>,
    #[cfg(feature = "slack")]
    slack: Option<web::SlackHook>,
    #[cfg(feature = "chat-relay")]
    relay: Option<web::RelayHook>,
}

/// The durable files of the owner, and the lock of its home.
#[cfg(feature = "durability")]
struct HostDurability {
    durability: durability::Durability,
    /// Held until the files close, so no other daemon opens the home.
    _home: durability::HomeLock,
}

/// The owner of `lg serve`, and where its files live.
struct Owner {
    /// The config of the owner.
    config: Config,
    /// The config file that a reload reads.
    file: Option<PathBuf>,
    /// `$USER`: the owner when the config file names none.
    user: Option<String>,
    /// The text of `LG_CONFIG_TOML`. The daemon writes it to `file` after it
    /// opens the database.
    text: Option<String>,
    /// The config folder, absolute. For the text of `LG_CONFIG_TOML`, it is
    /// the data folder, as before issue #163.
    folder: Option<PathBuf>,
    /// `$HOME`. A reload expands `~` in a folder of the config to it.
    home: Option<PathBuf>,
    /// The database path. Its folder is the home of the owner.
    db: PathBuf,
    /// The socket of the owner.
    socket: PathBuf,
}

/// Fails when another daemon holds the database `db`. The daemon takes
/// the lock for good at its start, after the app binds. So this check runs
/// first, and a second `lg serve` fails at once, with the lock in its
/// message, rather than on its address.
fn check_free(db: &Path) -> Result<()> {
    if db.exists() {
        drop(
            autumn_harvest_sqlite::FileWriterLock::acquire(db).with_context(|| {
                format!(
                    "another lg serve or lg run holds the lock of {}",
                    db.display()
                )
            })?,
        );
    }
    Ok(())
}

/// The memory directories of the owner of `db`, whose moves to new
/// embeddings the hooks report while lg starts.
#[cfg(feature = "aletheia")]
fn memory_dirs(config: &Config, db: &Path) -> Vec<PathBuf> {
    memory::start_directories(config, db)
}

/// A build without `aletheia` has no memory directory.
#[cfg(not(feature = "aletheia"))]
const fn memory_dirs(_config: &Config, _db: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// The durable files of the host. A build without `durability` has none.
#[cfg(not(feature = "durability"))]
type HostDurability = std::convert::Infallible;

/// Takes the home of the owner, then opens its tenant database, when
/// `config` has a `[durability]`. The first start with durability moves
/// `lg.db` to the runtime file (ADR 0048).
#[cfg(feature = "durability")]
async fn open_durability(config: &Config, db: &Path) -> Result<Option<HostDurability>> {
    let Some(section) = &config.durability else {
        return Ok(None);
    };
    // The home comes first, so a second host stops before its files ship.
    let runtime = durability::runtime_path(section, db, &config.owner)?;
    let home = durability::take_home(db, &runtime)?;
    // The fleet token is a secret of the host, so it reads through the
    // house keys.
    let token = match &section.ownership {
        Some(ownership) => {
            house_keys::HouseKeys::load(db, house_keys::process_env())?.get(&ownership.token_env)
        }
        None => None,
    };
    let opened = durability::Durability::open(section, db, &config.owner, token).await?;
    tracing::info!(root = %opened.root().display(), "the tenant database is durable");
    Ok(Some(HostDurability {
        durability: opened,
        _home: home,
    }))
}

/// A build without `durability` opens no tenant database.
/// `features::check` refuses a `[durability]` before this.
#[cfg(not(feature = "durability"))]
#[expect(
    clippy::unused_async,
    reason = "it stands in for the async open of a build with `durability`"
)]
async fn open_durability(_config: &Config, _db: &Path) -> Result<Option<HostDurability>> {
    Ok(None)
}

/// The marker of a home whose host handed off its owner (M5.9). Its host
/// database is `db`.
#[cfg(feature = "durability")]
fn handoff_marker(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(".handed-off");
    PathBuf::from(name)
}

/// Refuses to serve a home that handed off its owner to another Sprite.
#[cfg(feature = "durability")]
fn check_not_handed_off(config: &Config, db: &Path) -> Result<()> {
    if config.durability.is_none() {
        return Ok(());
    }
    let marker = handoff_marker(db);
    if let Ok(text) = std::fs::read_to_string(&marker) {
        anyhow::bail!(
            "this host {}: its owner moved to another Sprite. Remove {} to serve here again",
            text.trim(),
            marker.display()
        );
    }
    Ok(())
}

/// The handoff of the host, when it claims its slots in zerg and the owner
/// hook serves (M5.9).
#[cfg(feature = "durability")]
fn handoff_of(config: &Config, db: &Path, owner_hook: bool) -> Option<web::hooks::Handoff> {
    let claims = config
        .durability
        .as_ref()
        .is_some_and(|durability| durability.ownership.is_some());
    (claims && owner_hook).then(|| web::hooks::Handoff {
        marker: handoff_marker(db),
        stop: Arc::new(system::stop_self),
    })
}

/// A build without `durability` never hands off.
#[cfg(not(feature = "durability"))]
const fn handoff_of(
    _config: &Config,
    _db: &Path,
    _owner_hook: bool,
) -> Option<web::hooks::Handoff> {
    None
}

/// Stops `lg serve` when the durable files are fenced, and gives the fence.
#[cfg(feature = "durability")]
fn watch_fence(host: Option<&HostDurability>) -> Option<durability::Fence> {
    let fence = host?.durability.fence();
    let watched = fence.clone();
    tokio::spawn(async move {
        let why = watched.wait().await;
        tracing::error!(%why, "the host is fenced: lg serve stops, and its next start claims again");
        system::stop_self();
    });
    Some(fence)
}

/// The fence of a build without `durability`: it never rises.
#[cfg(not(feature = "durability"))]
#[derive(Clone)]
struct NoFence;

#[cfg(not(feature = "durability"))]
impl NoFence {
    #[expect(
        clippy::unused_self,
        reason = "it stands in for the fence of a build with `durability`"
    )]
    const fn reason(&self) -> Option<String> {
        None
    }
}

/// A build without `durability` is never fenced.
#[cfg(not(feature = "durability"))]
const fn watch_fence(_host: Option<&HostDurability>) -> Option<NoFence> {
    None
}

/// Closes the durable files, which ships their last writes. The home lock
/// goes after them.
#[cfg(feature = "durability")]
async fn close_durability(host: Option<HostDurability>) {
    if let Some(host) = host {
        host.durability.close().await;
    }
}

/// A build without `durability` has nothing to close.
#[cfg(not(feature = "durability"))]
#[expect(
    clippy::unused_async,
    reason = "it stands in for the async close of a build with `durability`"
)]
async fn close_durability(_host: Option<HostDurability>) {}

/// The tenant database and the runtime file in `host`, or `None` for each
/// to keep them beside the database.
#[cfg(feature = "durability")]
fn tenant_files(host: Option<&HostDurability>) -> (Option<PathBuf>, Option<PathBuf>) {
    host.and_then(|host| host.durability.tenant())
        .map_or((None, None), |tenant| {
            (
                Some(tenant.path().to_path_buf()),
                Some(tenant.runtime().to_path_buf()),
            )
        })
}

/// A build without `durability` keeps both files beside the database.
#[cfg(not(feature = "durability"))]
const fn tenant_files(_host: Option<&HostDurability>) -> (Option<PathBuf>, Option<PathBuf>) {
    (None, None)
}

/// `args` with each key of `[model]` that is set over its flag (ADR 0060).
/// A control plane that writes the config so picks the model of each agent.
/// The flags of `args` that `lg run` takes, as `lg serve` got them (ADR
/// `a-skill-proves-its-gain`).
#[cfg(feature = "skills")]
fn run_flags(args: &ServeArgs) -> Vec<std::ffi::OsString> {
    use clap::ValueEnum as _;
    let mut flags: Vec<std::ffi::OsString> = Vec::new();
    let mut flag = |name: &str, value: Option<String>| {
        if let Some(value) = value {
            flags.push(name.into());
            flags.push(value.into());
        }
    };
    let named =
        |value: Option<clap::builder::PossibleValue>| value.map(|v| v.get_name().to_owned());
    flag("--model", named(args.model.to_possible_value()));
    flag("--model-name", args.model_name.clone());
    flag("--base-url", args.base_url.clone());
    flag(
        "--reasoning",
        named(args.reasoning.and_then(|r| r.to_possible_value())),
    );
    flag(
        "--prefix-cache-ttl",
        named(args.prefix_cache_ttl.and_then(|t| t.to_possible_value())),
    );
    flag("--claude-endpoint", args.claude_endpoint.clone());
    flag(
        "--offline-call-log",
        args.offline_call_log
            .as_ref()
            .map(|path| path.display().to_string()),
    );
    flags
}

/// A copy of the config for the eval trials, and the folder of the
/// original, both absolute.
#[cfg(feature = "skills")]
#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    /// The copy, beside the database.
    file: PathBuf,
    /// The text of the config file at start.
    started: String,
    /// The folder of the original config. Relative paths of the config,
    /// such as the scripts and the projects, start here.
    folder: PathBuf,
}

/// Copies the config file `file` beside the database `db`, for the eval
/// trials. The config folder is `folder`, else the folder of `file`. A
/// trial runs in its own folder, so each path is absolute. A
/// reload writes the copy again as the config that runs, so a trial never
/// runs on a `[model]` that waits for a restart (see
/// [`skill_evals::ConfigCopy`]).
#[cfg(feature = "skills")]
fn config_snapshot(
    db: &Path,
    file: Option<&Path>,
    folder: Option<&Path>,
) -> Result<Option<Snapshot>> {
    let Some(file) = file.filter(|file| file.exists()) else {
        return Ok(None);
    };
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let folder = match folder {
        Some(folder) => std::path::absolute(folder).context("finding the config folder")?,
        None => std::path::absolute(file)
            .context("finding the config folder")?
            .parent()
            .map_or_else(|| PathBuf::from("/"), Path::to_path_buf),
    };
    let copy = std::path::absolute(db.with_extension("evals-config.toml"))
        .context("finding the folder of the database")?;
    std::fs::write(&copy, &text).with_context(|| format!("writing {}", copy.display()))?;
    // The config can hold the system prompt, so its copy is private, as
    // `lg.env.toml` is (ADR 0056).
    std::fs::metadata(&copy)
        .and_then(|meta| system::close(&copy, &meta))
        .with_context(|| format!("setting the mode of {}", copy.display()))?;
    Ok(Some(Snapshot {
        file: copy,
        started: text,
        folder,
    }))
}

/// The flags of an eval trial: those of `lg serve` and the folder of the
/// original config. The trial adds the config copy of its run.
#[cfg(feature = "skills")]
fn trial_flags(args: &ServeArgs, snapshot: Option<&Snapshot>) -> Vec<std::ffi::OsString> {
    // Each trial adds `--config` itself, with a private copy of the
    // config that its run pinned.
    let mut flags = run_flags(args);
    if let Some(snapshot) = snapshot {
        flags.push("--config-folder".into());
        flags.push(snapshot.folder.as_os_str().to_owned());
    }
    flags
}

/// The label of the model that `args` and a `[model]` section name, as
/// `<provider>:<name>`. A change of it runs every kept skill eval again.
#[cfg(feature = "skills")]
fn model_label(args: ServeArgs) -> skill_evals::ModelLabel {
    use clap::ValueEnum as _;
    Arc::new(move |model| {
        let merged = with_model(&args, model);
        let provider = merged
            .model
            .to_possible_value()
            .map(|value| value.get_name().to_owned())
            .unwrap_or_default();
        format!("{provider}:{}", merged.model_name.unwrap_or_default())
    })
}

fn with_model(args: &ServeArgs, model: &littleguy_core::ModelConfig) -> ServeArgs {
    use littleguy_core::ModelCacheTtl;
    let mut args = args.clone();
    if let Some(provider) = model.provider {
        args.model = provider.into();
    }
    if let Some(name) = &model.name {
        args.model_name = Some(name.clone());
    }
    if let Some(ttl) = model.prefix_cache_ttl {
        args.prefix_cache_ttl = Some(match ttl {
            ModelCacheTtl::FiveMinutes => CacheTtlChoice::FiveMinutes,
            ModelCacheTtl::OneHour => CacheTtlChoice::OneHour,
        });
    }
    if let Some(reasoning) = model.reasoning {
        args.reasoning = Some(reasoning.into());
    }
    #[cfg(feature = "council")]
    if let Some(name) = &model.council_name {
        args.council_model_name = Some(name.clone());
    }
    #[cfg(feature = "auto-approve")]
    if let Some(name) = &model.reviewer_name {
        args.reviewer_model_name = Some(name.clone());
    }
    #[cfg(feature = "tick-model")]
    if let Some(name) = &model.tick_name {
        args.tick_model_name = Some(name.clone());
    }
    #[cfg(feature = "tick-model")]
    if let Some(reasoning) = model.tick_reasoning {
        args.tick_reasoning = Some(reasoning.into());
    }
    args
}

/// The extras that `lg serve` and `lg run` both open beside the daemon:
/// the sandbox, the saved scripts and the jobs, the MCP tools, the memory
/// store and the side models. One function builds them for both, so the
/// two cannot drift. The parts that only `lg serve` starts keep their
/// defaults: the chats, San Mateo with its Google and API tools, camel and
/// the durable files.
///
/// # Errors
///
/// Returns an error when a sandbox runtime does not build, or a side model
/// misses its key or its name.
async fn shared_extras(
    config: &Config,
    args: &ServeArgs,
    db: &Path,
    keys: &Arc<house_keys::HouseKeys>,
    durable: Option<&HostDurability>,
    mcp_meta: &littleguy_core::mcp_meta::McpMeta,
    steps: &start_steps::Steps,
) -> Result<daemon::Extras> {
    #[cfg(any(
        feature = "auto-approve",
        feature = "council",
        feature = "batch",
        feature = "tick-model",
        feature = "skills",
        all(feature = "research", feature = "aletheia")
    ))]
    let secret = |var: &str| keys.get(var);
    // The code of the host backend never gets a variable that the config
    // names for a secret.
    let secrets = config.secret_vars();
    // One probe of the host toolchains serves each sandbox runtime and the
    // reload check (issue #268).
    steps.enter("the check of the sandbox");
    let toolchains = sandbox::ToolchainWatch::start(config.sandbox.as_ref());
    let sandbox = config
        .sandbox
        .as_ref()
        .map(|section| sandbox::runtime(section, &secrets, &toolchains))
        .transpose()?;
    steps.enter("the connect to the MCP servers");
    let mcp = tools::mcp_tools(&config.mcp, keys.lookup(), mcp_meta, db).await;
    #[cfg(feature = "aletheia")]
    steps.enter(start_steps::MEMORY_STEP);
    #[cfg(feature = "aletheia")]
    let (aletheia, memory_down) = open_memory(config, db, keys, durable).await;
    #[cfg(not(feature = "aletheia"))]
    let _ = durable;
    steps.enter("the read of the model window");
    // An old key still loads, so the agent starts (ADR
    // `one-permission-model`). Each note says what to write instead.
    for note in config.retired_notes() {
        tracing::warn!("{note}");
    }
    let window = model_window(args, db, &|var| keys.get(var)).await;
    #[cfg(not(any(
        feature = "auto-approve",
        feature = "council",
        feature = "tick-model",
        feature = "skills",
        all(feature = "research", feature = "aletheia")
    )))]
    let _ = (args, db);
    Ok(daemon::Extras {
        window,
        sandbox,
        #[cfg(feature = "scripts")]
        scripts: scripts::runtime(config, &toolchains)?,
        #[cfg(feature = "jobs")]
        jobs: jobs::runtime(config, &toolchains)?,
        toolchains,
        mcp,
        #[cfg(feature = "auto-approve")]
        reviewer: build_reviewer(args, db, secret)?,
        #[cfg(feature = "council")]
        council: build_council(args, db, secret)?,
        #[cfg(all(feature = "research", feature = "aletheia"))]
        judge: build_side_model(
            args,
            config
                .research
                .as_ref()
                .and_then(|research| research.judge.as_ref()),
            "[research] judge",
            db,
            secret,
        )?,
        #[cfg(feature = "skills")]
        vet: build_side_model(
            args,
            config.skills.vet.model.as_ref(),
            "[skills.vet] model",
            db,
            secret,
        )?,
        #[cfg(feature = "batch")]
        batch: build_batch(args, config, secret)?,
        #[cfg(feature = "tick-model")]
        tick: build_tick(args, db, secret)?,
        keys: Arc::clone(keys),
        #[cfg(feature = "aletheia")]
        aletheia,
        #[cfg(feature = "aletheia")]
        memory_down,
        ..daemon::Extras::default()
    })
}

/// The window of the main model of `args` (ADR
/// `the-window-of-the-model-bounds-the-op`): the model list of OpenRouter,
/// read from the base URL first with the key that `key` gives, kept beside
/// `db`, the table of lg, or the default window.
// With `subthreads`, the call from `thread_models` keeps this lint quiet.
#[cfg_attr(
    not(any(feature = "openai", feature = "subthreads")),
    expect(
        clippy::unused_async,
        reason = "the build with openai reads the model list of OpenRouter"
    )
)]
async fn model_window(
    args: &ServeArgs,
    db: &Path,
    key: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Option<window::Window> {
    let name = match args.model {
        ModelChoice::Offline => None,
        #[cfg(feature = "claude")]
        ModelChoice::Claude => Some(
            args.model_name
                .as_deref()
                .unwrap_or(littleguy_models::claude::DEFAULT_MODEL),
        ),
        _ => args.model_name.as_deref(),
    };
    #[cfg(feature = "openai")]
    let listed = if args.model == ModelChoice::OpenRouter {
        let key = key(Provider::OpenRouter.key_var()).filter(|key| !key.trim().is_empty());
        window::openrouter_list(db.parent(), args.base_url.as_deref(), key.as_deref()).await
    } else {
        None
    };
    #[cfg(not(feature = "openai"))]
    let listed: Option<std::collections::HashMap<String, u64>> = None;
    #[cfg(not(feature = "openai"))]
    let _ = (db, key);
    // The offline model has no name and no window. Any named model has one.
    let found = name.map(|_| window::resolve_or_default(name, listed.as_ref()));
    if let Some(found) = found {
        tracing::info!(
            tokens = found.tokens,
            source = found.source.name(),
            "the window of the model"
        );
    }
    #[cfg(feature = "tick-model")]
    if let Some(note) = tick_window_note(found, args.tick_model_name.as_deref(), listed.as_ref()) {
        tracing::warn!("{note}");
    }
    found
}

/// A warning when the tick model `tick` has a smaller window than the
/// live window `live` (ADR `a-tick-runs-on-a-cheaper-model`). The request
/// cap follows the live window, so a long tick may be too long for the
/// tick model.
#[cfg(feature = "tick-model")]
fn tick_window_note(
    live: Option<window::Window>,
    tick: Option<&str>,
    listed: Option<&std::collections::HashMap<String, u64>>,
) -> Option<String> {
    let (live, tick) = (live?, tick?);
    // A model that no list knows gets no warning: its window is a guess.
    let small = window::resolve(Some(tick), listed)?;
    (!littleguy_core::tick_model::fits(live.tokens, small.tokens)).then(|| {
        format!(
            "[model] tick_name `{tick}` has a window of {} tokens, less than the {} of the \
             main model. A long tick may be too long for it. Pick a tick model with a window \
             as large, or set [compaction] to keep requests short",
            small.tokens, live.tokens
        )
    })
}

/// Opens the daemon of `owner`, its socket, its camel routes, its chat
/// channels and its hooks.
#[expect(
    clippy::too_many_lines,
    reason = "one step per part of a daemon, in the order that they must open"
)]
async fn start_owner(
    owner: Owner,
    args: &ServeArgs,
    plan: &web::Plan,
    durable: Option<&HostDurability>,
    steps: &start_steps::Steps,
) -> Result<(Started, web::Owner, HostParts)> {
    steps.enter("the read of the keys");
    let (tenant, runtime) = tenant_files(durable);
    // The model comes from the config, then the flags.
    let args = &with_model(args, &owner.config.model);
    let Owner {
        config,
        file,
        user,
        text,
        folder,
        home,
        db,
        socket,
    } = owner;
    // The house keys open first: each secret below reads through them.
    let keys = Arc::new(house_keys::HouseKeys::open(
        &db,
        &house_keys::process_env(),
    )?);
    let secret = |var: &str| keys.get(var);
    let model = build_model(args, &db, secret)?;
    let links = links(
        args,
        secret,
        config.hooks.is_some(),
        config.chat_relay.as_ref(),
    )?;
    let uid = crate::system::uid();
    // San Mateo starts first, because the Google tools send through it.
    #[cfg(feature = "oauth")]
    steps.enter("the start of San Mateo");
    #[cfg(feature = "oauth")]
    let connections = connections(&config, &db, tenant.as_deref(), &keys).await?;
    // The camel reply routes send to the job loop, so the jobs come first.
    let (handle, jobs) = daemon::jobs(uid);
    // Each step that can fail runs before San Mateo joins the daemon. A
    // failed step stops San Mateo, so it does not write to the tenant
    // while the durable files close.
    let opened = Box::pin(async {
        let extras = daemon::Extras {
            #[cfg(feature = "google")]
            google: google_api(&config, connections.as_ref()),
            #[cfg(feature = "api")]
            api: api_link(&config, connections.as_ref()),
            #[cfg(feature = "projects")]
            accounts: connections.as_ref().and_then(oauth::Connections::accounts),
            #[cfg(feature = "camel-san-mateo")]
            camel: camel::Links {
                san_mateo: connections.as_ref().map(oauth::Connections::camel_steps),
                ..camel::Links::default()
            },
            #[cfg(all(feature = "camel", not(feature = "camel-san-mateo")))]
            camel: camel::Links::default(),
            #[cfg(feature = "slack")]
            slack: links.slack.is_some() || relayed(&links),
            #[cfg(not(feature = "slack"))]
            slack: relayed(&links),
            tenant,
            runtime: runtime.clone(),
            #[cfg(feature = "subthreads")]
            hosts_threads: true,
            #[cfg(feature = "subthreads")]
            thread_models: Some(Arc::new(thread_models::Maker {
                args: args.clone(),
                db: db.clone(),
                keys: Arc::clone(&keys),
            })),
            #[cfg(all(feature = "subthreads", feature = "durability"))]
            thread_files: durable
                .map(|host| host.durability.subthread_files())
                .transpose()?,
            ..shared_extras(
                &config,
                args,
                &db,
                &keys,
                durable,
                &littleguy_core::mcp_meta::McpMeta::default(),
                steps,
            )
            .await?
        };
        #[cfg(feature = "discord")]
        let discord = links.discord.is_some() || relayed(&links);
        #[cfg(not(feature = "discord"))]
        let discord = relayed(&links);
        // The hook token is read first, so a missing one fails before the
        // daemon opens its database.
        let tokens = hook_tokens(&config, &keys)?;
        steps.enter("the open of the daemon");
        let daemon = daemon::Daemon::open_with(&db, &config, model, uid, discord, extras)?;
        // The daemon holds the lock of the database now. No other
        // `lg serve` writes this file, so a reload reads only this text.
        if let (Some(text), Some(file)) = (&text, &file) {
            paths::write_env_config(file, text)?;
        }
        // The config folder publishes the first view of the daemon, which
        // reads the next wake from the runtime file.
        steps.enter("the read of the next wake");
        // The eval trials of skill drafts run as `lg run` with the flags
        // and the config of this daemon (ADR `a-skill-proves-its-gain`).
        // They read a copy of the config that runs: each reload writes it
        // again, with the sections that wait for a restart as they started.
        #[cfg(feature = "skills")]
        let snapshot = config_snapshot(&db, file.as_deref(), folder.as_deref())?;
        #[cfg(feature = "skills")]
        let daemon = daemon.with_skill_evals(
            skill_evals::Link::new(
                skill_evals::Launch {
                    exe: std::env::current_exe().context("finding the lg program")?,
                    args: trial_flags(args, snapshot.as_ref()),
                    db: db.clone(),
                    config: snapshot.as_ref().map(|snapshot| snapshot.file.clone()),
                },
                model_label(args.clone()),
            )
            .with_config_copy(snapshot.map(|snapshot| skill_evals::ConfigCopy {
                to: snapshot.file,
                started: snapshot.started,
            })),
        );
        // The daemon watches its config file, and `lg reload` reads it too.
        let daemon = with_config_file(daemon.with_home(home), file, folder.as_deref(), user);
        steps.enter("the start of the socket and the routes");
        let listener = daemon::bind(&socket).await?;
        let runtime_db = runtime.unwrap_or_else(|| db.clone());
        #[cfg(feature = "camel")]
        let camel = camel(
            &config,
            daemon.camel_mapper(&config),
            &runtime_db,
            jobs.asker(),
        )
        .await?;
        #[cfg(not(feature = "camel"))]
        let camel: Option<camel::Camel> = {
            let _ = &runtime_db;
            None
        };
        Ok::<_, anyhow::Error>((daemon, listener, camel, tokens))
    })
    .await;
    let (daemon, listener, camel, tokens) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            #[cfg(feature = "oauth")]
            if let Some(started) = connections {
                started.stop().await;
            }
            return Err(error);
        }
    };
    #[cfg(feature = "oauth")]
    let daemon = match connections {
        Some(started) => daemon.with_connections(started),
        None => daemon,
    };
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    let logins = web::Logins::new(web::base_url(plan.bind));
    // A daemon whose pages do not serve refuses `lg ui`.
    let daemon = if plan.pages {
        daemon.with_logins(logins.clone())
    } else {
        daemon
    };
    let parts = HostParts {
        hooks: tokens.tick,
        owner_hook: tokens.owner,
        #[cfg(feature = "slack")]
        slack: slack_hook(&links, &daemon, &handle),
        #[cfg(feature = "chat-relay")]
        relay: links
            .relay
            .is_some()
            .then(|| web::RelayHook::new(config.owner.as_str(), daemon.relay_inbox(&handle))),
    };
    let pages = web::Owner::new(config.owner.as_str(), handle, logins);
    let started = Started {
        daemon,
        listener,
        links,
        camel,
        jobs,
    };
    Ok((started, pages, parts))
}

/// Ships the runtime of `durable` beside its tenant (ADR 0053) once the
/// daemon listens.
///
/// The first ship folds the WAL into the runtime file and copies the whole
/// file, which is gigabytes on a busy agent. On the disk of a Sprite, that
/// work can hold up each later step of the start (ADR
/// `a-start-leaves-the-disk-to-itself`). The daemon runs no job before it
/// listens, so no turn waits longer for its ship. The daemon drops its
/// `durable` when it ends, so [`close_files`] has the last one.
#[cfg(feature = "durability")]
fn ship_after_start<F: Send + Sync + 'static>(
    mut started: Started,
    durable: Arc<OpenFiles<F>>,
) -> Started {
    started.daemon = started.daemon.with_after_start(move || {
        if let Some((Some(host), _)) = durable.get() {
            host.durability.ship_runtime()?;
        }
        Ok(())
    });
    started
}

/// A build with no durability ships nothing.
#[cfg(not(feature = "durability"))]
fn ship_after_start<F>(started: Started, durable: Arc<OpenFiles<F>>) -> Started {
    drop(durable);
    started
}

/// Runs the daemon until `stop`, then waits for it to end.
async fn run_owner(started: Started, stop: Arc<tokio::sync::Notify>) -> Result<()> {
    let stopped = async move { stop.notified().await };
    daemon::run(
        started.daemon,
        started.listener,
        started.links,
        started.camel,
        started.jobs,
        stopped,
    )
    .await
}

/// Logs the owner, the database, the socket and the model of `lg serve`.
/// The owner can come from USER (issue 123), and an empty variable gives
/// a default (issue #164). So the log names each value, and a change that
/// nobody wanted is easy to see.
fn log_start(args: &ServeArgs, config: &Config, db: &Path, socket: &Path) {
    tracing::info!(owner = %config.owner, "lg serve starts for this owner");
    let model = with_model(args, &config.model);
    let provider = model
        .model
        .to_possible_value()
        .map(|value| value.get_name().to_owned())
        .unwrap_or_default();
    tracing::info!(
        db = %db.display(),
        socket = %socket.display(),
        model = provider,
        model_name = model.model_name.as_deref().unwrap_or("default"),
        "lg serve uses this database, socket and model"
    );
}

/// A start that runs. The drop ends its last step and frees the Sprite.
struct Begun {
    steps: Arc<start_steps::Steps>,
    _hold: Option<sprite_task::Hold>,
}

impl Drop for Begun {
    fn drop(&mut self) {
        self.steps.end();
    }
}

/// Begins the start behind `ready`: holds the Sprite, and watches the steps
/// (ADR `a-stuck-start-says-so`).
async fn begin(ready: &web::Ready) -> Begun {
    let hold = sprite_task::Hold::start("lg-start").await;
    let steps = ready.steps();
    steps.enter("the start of the daemon");
    let (moving, failing) = (ready.clone(), ready.clone());
    if let Err(error) = start_steps::watch(
        Arc::clone(&steps),
        move || moving.moving(),
        move |why| failing.fail(why),
    ) {
        tracing::warn!(%error, "nothing watches the steps of the start");
    }
    Begun { steps, _hold: hold }
}

/// Sets the time of a slow statement from the environment.
fn set_slow_sql() -> Result<()> {
    let slow = littleguy_stores::sql_profile::slow_of(
        std::env::var(littleguy_stores::sql_profile::SLOW_VAR)
            .ok()
            .as_deref(),
    )
    .map_err(anyhow::Error::msg)?;
    littleguy_stores::sql_profile::global().set_slow(slow);
    Ok(())
}

/// The durable files that a start opens, and their fence.
type OpenFiles<F> = std::sync::OnceLock<(Option<HostDurability>, Option<F>)>;

/// Closes the durable files that the start opened, and returns their fence.
async fn close_files<F: Clone + Send + Sync>(durable: Arc<OpenFiles<F>>) -> Option<F> {
    match Arc::try_unwrap(durable).map(std::sync::OnceLock::into_inner) {
        Ok(Some((files, fence))) => {
            close_durability(files).await;
            fence
        }
        // The start ended before it opened them.
        Ok(None) => None,
        Err(shared) => {
            tracing::warn!("the durable files are still in use, so they do not close here");
            shared.get().and_then(|(_, fence)| fence.clone())
        }
    }
}

async fn serve(socket: PathBuf, args: ServeArgs, env: &Env) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::net::SocketAddr::from_pathname(&socket).with_context(|| {
        format!(
            "invalid --socket path {}: choose a shorter Unix socket path",
            socket.display()
        )
    })?;
    let folder = config_folder(args.config.as_deref(), env);
    let config = serve_config(args.config.as_deref(), env, folder.as_deref())?;
    features::check(&config)?;
    // The exporters send what waits when `serve` returns.
    let _telemetry = start_telemetry(&config, false)?;
    set_slow_sql()?;
    let db = match args.db.clone() {
        Some(db) => db,
        None => env.db()?,
    };
    let file = config_file(args.config.as_deref(), env, &db);
    log_start(&args, &config, &db, &socket);
    #[cfg(all(feature = "otel", feature = "disk"))]
    telemetry::metrics::watch_disk(db.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
    #[cfg(feature = "durability")]
    check_not_handed_off(&config, &db)?;
    // The app serves before the daemon starts, so a long start, as a move
    // of the memory to new embeddings, answers each hook with its state.
    // A second daemon on one database still fails before it binds. The check
    // runs before durability takes its home lock, so it never meets its own.
    check_free(&db)?;
    // autumn-web stops the process on a failed bind and gives no hint.
    // This check runs before the stores open and names the config key
    // (issue 130).
    let plan = web::Plan::of(&config);
    web::check_port(&plan)?;
    // Background work holds the Sprite from here on: each store call,
    // each ship of a replica and each pass of a loop (issue #289).
    sprite_task::install();
    let starting = web::Starting::new(memory_dirs(&config, &db));
    // The handoff serves only beside the owner hook, which the start makes.
    let claims_handoff = handoff_of(&config, &db, true);
    let owner = Owner {
        config,
        file,
        user: env.user.clone(),
        text: env.config_text.clone(),
        folder,
        home: env.home.clone(),
        db,
        socket: socket.clone(),
    };
    // The start opens the durable files as one of its steps, because that
    // can take a minute on a slow disk. They close below, after the daemon.
    let durable = Arc::new(std::sync::OnceLock::new());
    let task_durable = Arc::clone(&durable);
    // The socket is this daemon's only once its start binds it. A start
    // that fails on a socket that another daemon holds leaves it alone.
    let bound = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let task_bound = Arc::clone(&bound);
    let served = web::serve(starting, &plan, move |stop, ready| {
        tokio::spawn(async move {
            // A Sprite pauses when no request comes, and a long start
            // answers none. The task keeps it running until the start ends.
            let begun = begin(&ready).await;
            let started = Box::pin(async {
                // The tenant database opens before the daemon, which keeps
                // its stores there.
                begun.steps.enter("the open of the tenant database");
                let files = open_durability(&owner.config, &owner.db).await?;
                let fence = watch_fence(files.as_ref());
                let (files, _) = task_durable.get_or_init(|| (files, fence));
                start_owner(owner, &args, &plan, files.as_ref(), &begun.steps).await
            })
            .await;
            drop(begun);
            let (started, page, host) = match started {
                Ok(started) => {
                    task_bound.store(true, std::sync::atomic::Ordering::Release);
                    started
                }
                Err(error) => {
                    tracing::error!(error = %format!("{error:#}"), "lg serve did not start");
                    ready.fail(format!("{error:#}"));
                    // No daemon ran, so the durable files close with nothing
                    // more to ship.
                    drop(task_durable);
                    // lg stops at once, as before it served first: a
                    // second daemon on one database must fail fast, and
                    // the service starts lg again.
                    system::stop_self();
                    return Err(error);
                }
            };
            ready.serve(web::Web {
                owner: page,
                hooks: host.hooks,
                handoff: if host.owner_hook.is_some() {
                    claims_handoff
                } else {
                    None
                },
                owner_hook: host.owner_hook,
                #[cfg(feature = "slack")]
                slack: host.slack,
                #[cfg(feature = "chat-relay")]
                relay: host.relay,
            });
            let started = ship_after_start(started, task_durable);
            run_owner(started, stop).await
        })
    })
    .await;
    // A job of the host backend runs as a process group of `lg`. The
    // daemon has stopped, so no job outlives it (ADR
    // `jobs-run-on-the-host`).
    #[cfg(all(feature = "host-code", any(target_os = "linux", target_os = "macos")))]
    sandbox::host::close();
    // The daemon has stopped, so the durable files ship the last writes.
    let fence = close_files(durable).await;
    // The socket file goes with the daemon. A crash leaves it, and the next
    // start replaces it. A start that failed may not own the socket, so
    // the file stays.
    if bound.load(std::sync::atomic::Ordering::Acquire) {
        let _ = std::fs::remove_file(&socket);
    }
    // A fenced host ends with an error, so the service starts it again, and
    // the start claims again.
    if let Some(why) = fence.and_then(|fence| fence.reason()) {
        anyhow::bail!("the host was fenced: {why}");
    }
    served
}

/// Sends one request and prints the answer.
async fn ask(socket: &Path, request: &Request) -> Result<bool> {
    let response = client::send(socket, request).await?;
    let (text, ok) = client::render_for(socket, request, &response).await;
    out::line(&text)?;
    Ok(ok)
}

/// `lg threads`.
async fn threads(socket: &Path, command: Option<threads_command::ThreadsCommand>) -> Result<bool> {
    #[cfg(feature = "thread-resend")]
    if let Some(threads_command::ThreadsCommand::Show { thread }) = command {
        return show_thread(socket, thread).await;
    }
    ask(socket, &threads_command::ThreadsCommand::request(command)).await
}

/// Prints the turns of the side thread `thread`, then each message that got
/// no answer there.
#[cfg(feature = "thread-resend")]
async fn show_thread(socket: &Path, thread: littleguy_core::SubthreadId) -> Result<bool> {
    let show = Some(threads_command::ThreadsCommand::Show { thread });
    let shown = ask(socket, &threads_command::ThreadsCommand::request(show)).await?;
    let lost = client::send(socket, &Request::SubthreadUnanswered { thread }).await?;
    if let Response::SubthreadUnanswered { entries } = &lost
        && !entries.is_empty()
    {
        out::line(&client::render(&lost).0)?;
        out::line(&format!(
            "`lg threads resend {0}` sends it again, `lg threads dismiss {0}` lets it go",
            thread.get()
        ))?;
    }
    Ok(shown)
}

/// Prints the Ahead list of the next `hours` as an iCalendar file. A
/// refusal of the daemon goes to the error stream, so the output stays a
/// file or nothing.
#[cfg(feature = "ahead-ics")]
async fn ahead_calendar(socket: &Path, hours: u32) -> Result<bool> {
    let response = client::send(socket, &Request::Ahead { hours: Some(hours) }).await?;
    if let Response::Ahead {
        now_ms,
        entries,
        cancelled,
        calendar,
        ..
    } = &response
    {
        out::raw(&ahead_ics::calendar(
            *now_ms,
            calendar.as_deref(),
            entries,
            cancelled,
        ))?;
        Ok(true)
    } else {
        let (text, _) = client::render(&response);
        eprintln!("{text}");
        Ok(false)
    }
}

/// `lg memory`: the held writes, one node, the nodes of a label, or the
/// health of the memory.
async fn memory(
    socket: &Path,
    label: Option<String>,
    node: Option<u64>,
    limit: Option<u64>,
    held: Option<HeldCommand>,
) -> Result<bool> {
    if let Some(command) = held {
        return self::held(socket, command).await;
    }
    let request = match (label, node) {
        (_, Some(id)) => Request::MemoryNode { id },
        (Some(label), None) => Request::MemoryNodes { label, limit },
        (None, None) => Request::MemoryHealth,
    };
    ask(socket, &request).await
}

/// The request of `lg disk`: the report, or a sweep with `--sweep`.
const fn disk_request(sweep: bool, idle: bool) -> Request {
    match (sweep, idle) {
        (false, _) => Request::Disk,
        (true, false) => Request::DiskSweep {
            scope: disk::SweepScope::Stale,
        },
        (true, true) => Request::DiskSweep {
            scope: disk::SweepScope::Idle,
        },
    }
}

async fn run(cli: Cli) -> Result<bool> {
    let env = Env::from_process();
    // A task needs no socket, so it needs no HOME for one.
    let command = match cli.command {
        #[cfg(feature = "chatgpt-plan")]
        Command::ChatgptLogin => {
            use littleguy_models::chatgpt_plan::{Session, login};
            Box::pin(login(&Session::local()?, |url| {
                eprintln!("Continue with ChatGPT in a browser on this computer:\n{url}");
            }))
            .await?;
            out::line("Connected. Run lg chatgpt-models to see available models.")?;
            return Ok(true);
        }
        #[cfg(feature = "chatgpt-plan")]
        Command::ChatgptModels => {
            use littleguy_models::chatgpt_plan::{RELAY_TOKEN_VAR, models};
            let var = |name: &str| std::env::var(name).ok();
            // A relay token says that a relay holds the plan. Without one,
            // the local session answers.
            let base = var(RELAY_TOKEN_VAR)
                .filter(|token| !token.trim().is_empty())
                .and_then(|_| var("LG_BASE_URL"));
            let grant = plan_grant(base.as_deref(), &var)?;
            for slug in Box::pin(models(&grant)).await? {
                out::line(&slug)?;
            }
            return Ok(true);
        }
        #[cfg(feature = "chatgpt-plan")]
        Command::ChatgptExport => {
            use std::io::Write as _;
            littleguy_models::chatgpt_plan::Session::local()?.hand_off(|text| {
                let mut out = std::io::stdout().lock();
                writeln!(out, "{text}")?;
                out.flush()
            })?;
            eprintln!(
                "Paste the line above into the ChatGPT plan field of the Model keys page of \
                 zerg. This host no longer holds the grant."
            );
            return Ok(true);
        }
        Command::Run(args) => return Box::pin(one_shot::run(*args, &env)).await,
        // A fresh assistant needs no socket either.
        #[cfg(feature = "acp")]
        Command::Acp(args) if args.run => {
            return Box::pin(editor::fresh::serve(&args.serve, &env))
                .await
                .map(|()| true);
        }
        command => command,
    };
    let socket = match cli.socket {
        Some(socket) => socket,
        None => env.socket()?,
    };
    run_with_socket(command, socket, &env).await
}

async fn run_with_socket(command: Command, socket: PathBuf, env: &Env) -> Result<bool> {
    match command {
        // The task ran above, before the socket.
        Command::Run(_) => anyhow::bail!("lg run takes no socket"),
        #[cfg(feature = "chatgpt-plan")]
        Command::ChatgptLogin | Command::ChatgptModels | Command::ChatgptExport => {
            anyhow::bail!("ChatGPT plan commands take no socket")
        }
        Command::Serve(args) => Box::pin(serve(socket, args, env)).await.map(|()| true),
        #[cfg(feature = "acp")]
        Command::Acp(_) => editor::serve(socket)
            .await
            .map(|()| true)
            .map_err(Into::into),
        Command::Chat(args) => {
            let request = Request::Chat {
                message_id: client::message_key(args.message_id)?,
                text: args.text,
            };
            ask(&socket, &threads_command::beside(args.thread, request)).await
        }
        Command::Pair { code } => ask(&socket, &Request::Pair { code }).await,
        Command::Pairs => ask(&socket, &Request::Pairs).await,
        Command::Unpair { sender } => ask(&socket, &Request::Unpair { sender }).await,
        Command::Connect { integration } => ask(&socket, &Request::Connect { integration }).await,
        Command::Connections => ask(&socket, &Request::Connections).await,
        Command::Disconnect {
            integration,
            connection,
        } => {
            let request = Request::Disconnect {
                integration,
                connection,
            };
            ask(&socket, &request).await
        }
        Command::Approvals => ask(&socket, &Request::Approvals).await,
        Command::Threads { command } => threads(&socket, command).await,
        #[cfg(feature = "ahead-ics")]
        Command::Ahead { hours, ics: true } => ahead_calendar(&socket, hours).await,
        Command::Ahead { hours, .. } => ask(&socket, &Request::Ahead { hours: Some(hours) }).await,
        Command::Lately { hours } => ask(&socket, &Request::Lately { hours: Some(hours) }).await,
        Command::Reflexes { command } => ask(&socket, &reflexes_request(command)).await,
        Command::Reversibility { command: None } => ask(&socket, &Request::Reversibility).await,
        Command::Reversibility {
            command: Some(ReversibilityCommand::Clear { tool }),
        } => ask(&socket, &Request::ReversibilityClear { tool }).await,
        Command::Diary { days } => ask(&socket, &Request::Diary { days: Some(days) }).await,
        Command::Rhythm { days } => ask(&socket, &Request::Rhythm { days: Some(days) }).await,
        Command::BriefWait { days } => ask(&socket, &Request::BriefWait { days: Some(days) }).await,
        Command::Sources { days } => ask(&socket, &Request::Sources { days: Some(days) }).await,
        Command::Spend { days } => ask(&socket, &spend_request(days)).await,
        Command::History { id, find } => ask(&socket, &history_request(id, find)).await,
        Command::Approve { id } => ask(&socket, &Request::Approve { id }).await,
        Command::Deny { id, reason } => ask(&socket, &Request::Deny { id, reason }).await,
        Command::Undo { call, request } => ask(&socket, &Request::Undo { id: request, call }).await,
        Command::Reconcile { id, happened } => {
            ask(&socket, &Request::Reconcile { id, happened }).await
        }
        Command::Refine(command) => ask(&socket, &command.request()?).await,
        Command::Recall {
            query,
            what,
            limit,
            as_of,
        } => {
            let request = Request::Recall {
                query,
                what,
                limit,
                as_of,
            };
            ask(&socket, &request).await
        }
        Command::Memory {
            label,
            node,
            limit,
            held,
        } => memory(&socket, label, node, limit, held).await,
        Command::Disk { sweep, idle } => ask(&socket, &disk_request(sweep, idle)).await,
        Command::Patches => ask(&socket, &Request::Patches).await,
        Command::Skills(command) => skills(&socket, command).await,
        Command::Scripts => ask(&socket, &Request::Scripts).await,
        Command::Script(command) => script(&socket, command).await,
        Command::Patch(command) => patch(&socket, command).await,
        Command::Mutants { project, open } => ask(&socket, &mutants_request(project, open)).await,
        Command::Ui => ask(&socket, &Request::UiLink).await,
        Command::Reload => ask(&socket, &Request::Reload).await,
        Command::New => ask(&socket, &Request::NewConversation).await,
        #[cfg(feature = "sealed-keys")]
        Command::Keys(args) => keys(args, env),
        #[cfg(feature = "aletheia")]
        Command::Embeddings(args) => embeddings(&args, env),
    }
}

/// The late exporters of the process, which `lg serve` starts.
#[cfg(feature = "otel")]
static LATE: std::sync::OnceLock<std::sync::Arc<telemetry::Late>> = std::sync::OnceLock::new();

/// Starts the exporters of `[telemetry]`, when the config has the section.
///
/// # Errors
///
/// Returns an error when the token of the section is not set, or an
/// exporter does not build.
#[cfg(feature = "otel")]
fn start_telemetry(config: &Config, trial: bool) -> Result<Option<telemetry::Guard>> {
    let Some(section) = &config.telemetry else {
        return Ok(None);
    };
    let Some(late) = LATE.get() else {
        tracing::warn!("no OpenTelemetry layer is installed, so [telemetry] sends nothing");
        return Ok(None);
    };
    telemetry::start(late, section, config.owner.as_str(), trial, |name| {
        std::env::var(name).ok()
    })
    .map(Some)
}

/// A build without `otel` refuses `[telemetry]` in `features::check`, so
/// it starts nothing.
#[cfg(not(feature = "otel"))]
#[expect(clippy::unnecessary_wraps, reason = "the build with otel can fail")]
const fn start_telemetry(_: &Config, _: bool) -> Result<Option<telemetry::Guard>> {
    Ok(None)
}

#[tokio::main]
async fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_env("LG_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // The OpenTelemetry layers go in now. Their exporters start when
    // `lg serve` reads `[telemetry]` (ADR `opentelemetry`).
    #[cfg(feature = "otel")]
    let late = match telemetry::install(filter) {
        Ok(late) => Some(late),
        Err(error) => {
            eprintln!("warning: {error:#}");
            None
        }
    };
    #[cfg(not(feature = "otel"))]
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    // The first install of a process wins. Install the post-quantum
    // provider before any dependency installs its own (issue #158).
    #[cfg(any(
        feature = "claude",
        feature = "openai",
        feature = "discord",
        feature = "slack",
        feature = "web",
        feature = "mcp",
        feature = "otel"
    ))]
    littleguy_core::tls::install_default();
    #[cfg(feature = "otel")]
    if let Some(late) = late {
        let _ = LATE.set(late);
    }
    match Box::pin(run(empty_vars::parse::<Cli>())).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) if error.is::<out::ReaderGone>() => ExitCode::from(out::READER_GONE),
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(2)
        }
    }
}

/// The request of `lg history`: a find, one conversation, or the list.
fn history_request(id: Option<i64>, find: Option<String>) -> Request {
    match (id, find) {
        (_, Some(words)) => Request::FindPast { words },
        (Some(id), None) => Request::Conversation { id },
        (None, None) => Request::Conversations,
    }
}

/// The spend of the last `days` days, up to now.
fn spend_request(days: u32) -> Request {
    Request::Spend {
        since_ms: spend_since(jiff::Timestamp::now().as_millisecond(), days),
    }
}

/// The start of a window of `days` that ends at `now_ms`.
fn spend_since(now_ms: i64, days: u32) -> i64 {
    now_ms.saturating_sub(i64::from(days).saturating_mul(24 * 60 * 60 * 1000))
}

/// The lock of the tests that read or reset the global SQL profile. Each
/// test of this binary shares the profile, so a reset in one test clears
/// what another test reads.
#[cfg(test)]
static SQL_PROFILE_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    #[test]
    fn the_shelf_takes_a_count_of_days() {
        let shelf = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Skills(SkillsCommand::Shelf { days }) => days,
            _ => panic!("not the shelf"),
        };
        assert_eq!(shelf(&["lg", "skills", "shelf", "--days", "7"]), 7);
        assert_eq!(shelf(&["lg", "skills", "shelf"]), 28);
    }

    #[test]
    fn sources_take_a_count_of_days() {
        let sources = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Sources { days } => days,
            _ => panic!("not the sources"),
        };
        assert_eq!(sources(&["lg", "sources", "--days", "7"]), 7);
        assert_eq!(sources(&["lg", "sources"]), 14);
    }

    #[test]
    fn brief_wait_takes_a_count_of_days() {
        match Cli::try_parse_from(["lg", "brief-wait", "--days", "14"])
            .unwrap()
            .command
        {
            Command::BriefWait { days } => assert_eq!(days, 14),
            _ => panic!("not the brief wait"),
        }
        match Cli::try_parse_from(["lg", "brief-wait"]).unwrap().command {
            Command::BriefWait { days } => assert_eq!(days, 28),
            _ => panic!("not the brief wait"),
        }
    }

    #[test]
    fn the_vet_of_the_kept_library_runs_only_as_a_dry_run() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
        match parse(&["lg", "skills", "vet", "--all", "--dry-run"]).unwrap() {
            Command::Skills(SkillsCommand::Vet { name, all, .. }) => {
                assert_eq!(name, None);
                assert!(all);
            }
            _ => panic!("not the vet"),
        }
        match parse(&["lg", "skills", "vet", "rotate", "--dry-run"]).unwrap() {
            Command::Skills(SkillsCommand::Vet { name, .. }) => {
                assert_eq!(name.as_deref(), Some("rotate"));
            }
            _ => panic!("not the vet"),
        }
        assert!(parse(&["lg", "skills", "vet", "--all"]).is_err());
        assert!(parse(&["lg", "skills", "vet", "--dry-run"]).is_err());
        assert!(parse(&["lg", "skills", "vet", "rotate", "--all", "--dry-run"]).is_err());
        match parse(&["lg", "skills", "metaskill", "--write", "guide"]).unwrap() {
            Command::Skills(SkillsCommand::Metaskill { write, .. }) => {
                assert_eq!(write, Some(PathBuf::from("guide")));
            }
            _ => panic!("not the metaskill"),
        }
        match parse(&["lg", "skills", "metaskill", "--accept", "4", "--anyway"]).unwrap() {
            Command::Skills(SkillsCommand::Metaskill { accept, anyway, .. }) => {
                assert_eq!(accept, Some(4));
                assert!(anyway);
            }
            _ => panic!("not the metaskill"),
        }
        assert!(parse(&["lg", "skills", "metaskill", "--anyway"]).is_err());
        match parse(&["lg", "skills", "metaskill", "--compare"]).unwrap() {
            Command::Skills(SkillsCommand::Metaskill { compare, .. }) => assert!(compare),
            _ => panic!("not the metaskill"),
        }
        assert!(parse(&["lg", "skills", "metaskill", "--compare", "--accept", "1"]).is_err());
        assert!(
            parse(&[
                "lg",
                "skills",
                "metaskill",
                "--accept",
                "1",
                "--decline",
                "2"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "lg",
                "skills",
                "metaskill",
                "--write",
                "g",
                "--decline",
                "2"
            ])
            .is_err()
        );
    }

    #[test]
    fn rhythm_takes_a_count_of_days() {
        match Cli::try_parse_from(["lg", "rhythm", "--days", "60"])
            .unwrap()
            .command
        {
            Command::Rhythm { days } => assert_eq!(days, 60),
            _ => panic!("not the rhythm"),
        }
        match Cli::try_parse_from(["lg", "rhythm"]).unwrap().command {
            Command::Rhythm { days } => assert_eq!(days, 28),
            _ => panic!("not the rhythm"),
        }
    }

    #[test]
    fn diary_takes_a_count_of_days() {
        match Cli::try_parse_from(["lg", "diary", "--days", "14"])
            .unwrap()
            .command
        {
            Command::Diary { days } => assert_eq!(days, 14),
            _ => panic!("not the diary"),
        }
        match Cli::try_parse_from(["lg", "diary"]).unwrap().command {
            Command::Diary { days } => assert_eq!(days, 7),
            _ => panic!("not the diary"),
        }
    }

    #[test]
    fn history_finds_lists_or_shows_one() {
        let request = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::History { id, find } => history_request(id, find),
            _ => panic!("not history"),
        };
        assert_eq!(request(&["lg", "history"]), Request::Conversations);
        assert_eq!(
            request(&["lg", "history", "7"]),
            Request::Conversation { id: 7 }
        );
        assert_eq!(
            request(&["lg", "history", "--find", "the dentist"]),
            Request::FindPast {
                words: String::from("the dentist")
            }
        );
        assert!(
            Cli::try_parse_from(["lg", "history", "7", "--find", "x"]).is_err(),
            "a find reads every conversation, not one"
        );
    }

    /// The trials read a copy of the config at an absolute path, as the
    /// daemon started (ADR `a-skill-proves-its-gain`).
    #[cfg(feature = "skills")]
    #[test]
    fn the_trials_read_an_absolute_copy_of_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lg.toml");
        std::fs::write(&file, "[model]\nname = \"a\"\n").unwrap();
        let db = dir.path().join("lg.db");
        let snapshot = super::config_snapshot(&db, Some(&file), None)
            .unwrap()
            .unwrap();
        // Relative paths of the config keep the folder of the original.
        assert_eq!(snapshot.folder, std::path::absolute(dir.path()).unwrap());
        let copy = snapshot.file.clone();
        assert!(copy.is_absolute());
        // An edit after the start does not reach the trials by itself.
        std::fs::write(&file, "system = \"new\"\n[model]\nname = \"b\"\n").unwrap();
        assert!(std::fs::read_to_string(&copy).unwrap().contains("\"a\""));
        // A reload writes the config that runs: the live `system`, and the
        // `[model]` that waits for a restart.
        let link = crate::skill_evals::Link::new(
            crate::skill_evals::Launch {
                exe: PathBuf::from("lg"),
                args: Vec::new(),
                db: db.clone(),
                config: None,
            },
            std::sync::Arc::new(|_: &littleguy_core::ModelConfig| String::from("m")),
        )
        .with_config_copy(Some(crate::skill_evals::ConfigCopy {
            to: copy.clone(),
            started: snapshot.started,
        }));
        assert_eq!(
            link.config_digest(None),
            link.config_digest(None),
            "no reload keeps the copy"
        );
        assert!(std::fs::read_to_string(&copy).unwrap().contains("\"a\""));
        // The copy takes the text that the reload accepted, never the file
        // as it is later.
        let accepted = "system = \"new\"\n[model]\nname = \"b\"\n";
        std::fs::write(&file, "system = \"later\"\n").unwrap();
        let digest = link.config_digest(Some(accepted));
        let running = std::fs::read_to_string(&copy).unwrap();
        assert!(
            running.contains("\"new\"") && running.contains("\"a\""),
            "{running}"
        );
        assert_eq!(digest.len(), 64);
        assert_eq!(
            link.config_digest(Some(accepted)),
            digest,
            "the same config, the same digest"
        );
        assert_eq!(super::config_snapshot(&db, None, None).unwrap(), None);
        let missing = dir.path().join("none.toml");
        assert_eq!(
            super::config_snapshot(&db, Some(&missing), None).unwrap(),
            None
        );
        // The config folder of the text of `LG_CONFIG_TOML` is the data
        // folder, not the folder of the file beside the database.
        let data = dir.path().join("data");
        let snapshot = super::config_snapshot(&db, Some(&file), Some(&data))
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.folder, std::path::absolute(&data).unwrap());
    }

    #[test]
    fn reflexes_shows_them_or_turns_one_switch() {
        use littleguy_core::reflex_verdict::Switch;

        let command = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
        assert!(matches!(
            command(&["lg", "reflexes"]).unwrap(),
            Command::Reflexes { command: None }
        ));
        assert!(matches!(
            command(&["lg", "reflexes", "set", "index", "always"]).unwrap(),
            Command::Reflexes {
                command: Some(ReflexesCommand::Set { name, switch: Switch::Kept })
            } if name == "index"
        ));
        assert!(command(&["lg", "reflexes", "set", "index", "on"]).is_err());
        assert!(command(&["lg", "reflexes", "set", "index"]).is_err());
        assert!(matches!(
            command(&["lg", "reflexes", "try", "index"]).unwrap(),
            Command::Reflexes {
                command: Some(ReflexesCommand::Try { name: Some(name), draft: None })
            } if name == "index"
        ));
        assert!(command(&["lg", "reflexes", "try", "--draft", "3"]).is_ok());
        assert!(command(&["lg", "reflexes", "try"]).is_err());
        assert!(command(&["lg", "reflexes", "try", "index", "--draft", "3"]).is_err());
    }

    #[test]
    fn reversibility_shows_the_counters_or_clears_one_tool() {
        let command = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
        assert!(matches!(
            command(&["lg", "reversibility"]).unwrap(),
            Command::Reversibility { command: None }
        ));
        assert!(matches!(
            command(&["lg", "reversibility", "clear", "note"]).unwrap(),
            Command::Reversibility {
                command: Some(ReversibilityCommand::Clear { tool })
            } if tool == "note"
        ));
        assert!(command(&["lg", "reversibility", "clear"]).is_err());
        assert!(command(&["lg", "reversibility", "--days", "3"]).is_err());
    }

    #[test]
    fn undo_takes_a_step_and_reconcile_takes_an_answer() {
        let command = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
        assert!(matches!(
            command(&["lg", "undo", "3:0"]).unwrap(),
            Command::Undo { call, request: None } if call == "3:0"
        ));
        assert!(matches!(
            command(&["lg", "undo", "n1", "--request", "4"]).unwrap(),
            Command::Undo { call, request: Some(4) } if call == "n1"
        ));
        // The words of the buttons and of the notice are the words here.
        for happened in [
            protocol::Happened::Ran,
            protocol::Happened::NotRun,
            protocol::Happened::Clear,
        ] {
            assert!(matches!(
                command(&["lg", "reconcile", "4", happened.word()]).unwrap(),
                Command::Reconcile { id: 4, happened: read } if read == happened
            ));
        }
        assert!(command(&["lg", "reconcile", "4", "maybe"]).is_err());
    }

    #[test]
    fn lately_takes_a_window_in_hours() {
        match Cli::try_parse_from(["lg", "lately", "--hours", "6"])
            .unwrap()
            .command
        {
            Command::Lately { hours } => assert_eq!(hours, 6),
            _ => panic!("not lately"),
        }
        match Cli::try_parse_from(["lg", "lately"]).unwrap().command {
            Command::Lately { hours } => assert_eq!(hours, 24),
            _ => panic!("not lately"),
        }
    }

    #[test]
    fn ahead_takes_a_window_in_hours() {
        match Cli::try_parse_from(["lg", "ahead", "--hours", "6"])
            .unwrap()
            .command
        {
            Command::Ahead { hours, .. } => assert_eq!(hours, 6),
            _ => panic!("not ahead"),
        }
        match Cli::try_parse_from(["lg", "ahead"]).unwrap().command {
            Command::Ahead { hours, .. } => assert_eq!(hours, 48),
            _ => panic!("not ahead"),
        }
    }

    #[cfg(feature = "ahead-ics")]
    #[test]
    fn ahead_prints_a_calendar_on_ask() {
        match Cli::try_parse_from(["lg", "ahead", "--ics", "--hours", "168"])
            .unwrap()
            .command
        {
            Command::Ahead { hours, ics } => assert_eq!((hours, ics), (168, true)),
            _ => panic!("not ahead"),
        }
        match Cli::try_parse_from(["lg", "ahead"]).unwrap().command {
            Command::Ahead { ics, .. } => assert!(!ics, "the table is the default"),
            _ => panic!("not ahead"),
        }
    }

    #[test]
    fn spend_takes_a_window_in_days() {
        match Cli::try_parse_from(["lg", "spend", "--days", "7"])
            .unwrap()
            .command
        {
            Command::Spend { days } => assert_eq!(days, 7),
            _ => panic!("not spend"),
        }
        match Cli::try_parse_from(["lg", "spend"]).unwrap().command {
            Command::Spend { days } => assert_eq!(days, 1),
            _ => panic!("not spend"),
        }
        // Zero days hold nothing, and the answer would read as a fact
        // about the ledger (issue #522).
        assert!(Cli::try_parse_from(["lg", "spend", "--days", "0"]).is_err());
        assert_eq!(super::spend_since(10 * 86_400_000, 7), 3 * 86_400_000);
        assert_eq!(super::spend_since(0, 1), -86_400_000);
    }

    use super::*;

    #[cfg(feature = "durability")]
    #[test]
    fn a_home_that_handed_off_does_not_serve_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let marker = handoff_marker(&db);
        assert_eq!(marker, dir.path().join("lg.db.handed-off"));
        let durable = Config::parse(
            "owner = \"mark\"\n[durability.replica]\npath = \"/r\"\n[durability.ownership]\nurl = \"https://zerg.fly.dev/fleet/ownership\"\nhost = \"lg-mark\"",
        )
        .unwrap();
        let alone = Config::parse("owner = \"mark\"").unwrap();
        assert!(check_not_handed_off(&durable, &db).is_ok());
        std::fs::write(&marker, "handed off at 2026-12-03T00:00:00Z").unwrap();
        let error = check_not_handed_off(&durable, &db).unwrap_err().to_string();
        assert!(error.contains("moved to another Sprite"), "{error}");
        assert!(error.contains("handed off at 2026-12-03"), "{error}");
        // A host without durability never hands off, so no marker binds it.
        assert!(check_not_handed_off(&alone, &db).is_ok());
        // The handoff serves only with the owner hook and a zerg claim.
        assert!(handoff_of(&durable, &db, true).is_some());
        assert!(handoff_of(&durable, &db, false).is_none());
        assert!(handoff_of(&alone, &db, true).is_none());
    }

    fn refine_request(words: &[&str]) -> Result<Request> {
        match Cli::try_parse_from(words).unwrap().command {
            Command::Refine(command) => command.request(),
            _ => panic!("not refine"),
        }
    }

    #[test]
    fn each_refine_command_sends_its_request() {
        let cases = [
            (vec!["lg", "refine", "propose"], Request::RefinePropose),
            (vec!["lg", "refine", "list"], Request::Overlays),
            (
                vec!["lg", "refine", "show", "3"],
                Request::OverlayShow { version: 3 },
            ),
            (
                vec!["lg", "refine", "activate", "2"],
                Request::OverlayActivate {
                    version: 2,
                    expected: None,
                },
            ),
            (vec!["lg", "refine", "rollback"], Request::OverlayRollback),
            (
                vec![
                    "lg",
                    "refine",
                    "case",
                    "add",
                    "Say hi.",
                    "--contains",
                    "hi",
                    "--absent",
                    "bye",
                ],
                Request::PromptCasePut {
                    id: None,
                    task: String::from("Say hi."),
                    checks: vec![
                        littleguy_core::skill_gate::Check::Contains(String::from("hi")),
                        littleguy_core::skill_gate::Check::Absent(String::from("bye")),
                    ],
                },
            ),
            (vec!["lg", "refine", "case", "list"], Request::PromptCases),
            (
                vec!["lg", "refine", "case", "rm", "case-1"],
                Request::PromptCaseDelete {
                    id: String::from("case-1"),
                },
            ),
            (
                vec!["lg", "refine", "optimize"],
                Request::PromptOptimize { key: None },
            ),
            (vec!["lg", "refine", "runs"], Request::PromptCases),
            (
                vec!["lg", "refine", "run", "4"],
                Request::PromptRun { id: 4 },
            ),
        ];
        for (words, request) in cases {
            assert_eq!(refine_request(&words).unwrap(), request, "{words:?}");
        }
        assert!(Cli::try_parse_from(["lg", "refine", "show", "x"]).is_err());
    }

    #[test]
    fn refine_put_sends_the_file_text() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("base.json");
        std::fs::write(&file, "{}").unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(
            refine_request(&["lg", "refine", "put", path]).unwrap(),
            Request::OverlayPut {
                overlay: String::from("{}")
            }
        );
        assert_eq!(
            refine_request(&["lg", "refine", "measure", path]).unwrap(),
            Request::PromptMeasure {
                system: String::from("{}"),
                key: None,
            }
        );
        let missing = dir.path().join("none.json");
        let error = refine_request(&["lg", "refine", "put", missing.to_str().unwrap()])
            .unwrap_err()
            .to_string();
        assert!(error.contains("none.json"), "{error}");
    }

    #[cfg(all(feature = "auto-approve", feature = "openai"))]
    #[test]
    fn the_reviewer_runs_on_the_provider_of_the_assistant() {
        let db = Path::new("/d/lg.db");
        let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
        let plain = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
        ]);
        assert!(
            build_reviewer(&plain, db, key).unwrap().is_none(),
            "no flag, no own model"
        );
        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
            "--reviewer-model-name",
            "typesafe/jev-router",
        ]);
        let reviewer = build_reviewer(&args, db, key).unwrap().unwrap();
        assert_eq!(reviewer.model_id(), Some("openrouter:typesafe/jev-router"));
        let error = build_reviewer(&args, db, |_| None).err().unwrap();
        let error = format!("{error:#}");
        assert!(error.contains("--reviewer-model-name"), "{error}");
        assert!(error.contains("[model] reviewer_name"), "{error}");
    }

    #[cfg(all(feature = "council", feature = "openai"))]
    #[test]
    fn the_council_runs_on_the_provider_of_the_assistant() {
        let db = Path::new("/d/lg.db");
        let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
        let plain = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
        ]);
        assert!(
            build_council(&plain, db, key).unwrap().is_none(),
            "no flag, the model of the assistant"
        );
        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
            "--council-model-name",
            "small/voter",
        ]);
        let council = build_council(&args, db, key).unwrap().unwrap();
        assert_eq!(council.model_id(), Some("openrouter:small/voter"));
        let error = build_council(&args, db, |_| None).err().unwrap();
        let error = format!("{error:#}");
        assert!(error.contains("--council-model-name"), "{error}");
        assert!(error.contains("[model] council_name"), "{error}");
    }

    #[cfg(feature = "openai")]
    #[test]
    fn the_model_section_wins_over_the_flags() {
        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
        ]);
        let plain = with_model(&args, &littleguy_core::ModelConfig::default());
        assert_eq!(plain.model, ModelChoice::OpenRouter);
        assert_eq!(plain.model_name.as_deref(), Some("a/b"));
        let config = littleguy_core::Config::parse(
            "owner = \"mark\"\n[model]\nname = \"vendor/small\"\nreasoning = \"low\"\n\
             council_name = \"vendor/tiny\"\nreviewer_name = \"vendor/judge\"\n\
             prefix_cache_ttl = \"5m\"",
        )
        .unwrap();
        let set = with_model(&args, &config.model);
        assert_eq!(set.model, ModelChoice::OpenRouter, "the provider stays");
        assert_eq!(set.model_name.as_deref(), Some("vendor/small"));
        assert_eq!(set.reasoning, Some(ReasoningChoice::Low));
        assert_eq!(set.prefix_cache_ttl, Some(CacheTtlChoice::FiveMinutes));
        assert_eq!(plain.prefix_cache_ttl, None, "an hour by default");
        #[cfg(feature = "council")]
        assert_eq!(set.council_model_name.as_deref(), Some("vendor/tiny"));
        #[cfg(feature = "auto-approve")]
        assert_eq!(set.reviewer_model_name.as_deref(), Some("vendor/judge"));
        let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
        let model = build_model(&set, Path::new("/d/lg.db"), key).unwrap();
        assert_eq!(model.model_id(), Some("openrouter:vendor/small"));
        let offline =
            littleguy_core::Config::parse("owner = \"mark\"\n[model]\nprovider = \"offline\"")
                .unwrap();
        assert_eq!(
            with_model(&args, &offline.model).model,
            ModelChoice::Offline
        );
    }

    #[cfg(feature = "batch")]
    #[test]
    fn batches_need_openrouter_and_a_key_and_take_the_heartbeat_budget() {
        let config = |text: &str| {
            littleguy_core::Config::parse(&format!(
                "owner = \"mark\"\n[model]\nbatch = \"unattended\"\n{text}"
            ))
            .unwrap()
        };
        let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
        let none = |_: &str| None;
        let router = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
        ]);
        let on = config("[heartbeat]\nevery_minutes = 10");
        let plan = build_batch(&router, &on, key).unwrap().unwrap();
        assert_eq!(plan.minutes, 5, "half the heartbeat interval");
        let set = config("batch_wait_minutes = 12");
        assert_eq!(
            build_batch(&router, &set, key).unwrap().unwrap().minutes,
            12
        );
        let error = build_batch(&router, &on, none).unwrap_err();
        assert!(error.to_string().contains("OPENROUTER_API_KEY"), "{error}");
        let claude = serve_args(&["lg", "serve", "--model", "claude"]);
        let error = build_batch(&claude, &on, key).unwrap_err();
        assert!(error.to_string().contains("openrouter"), "{error}");
        let off = littleguy_core::Config::parse("owner = \"mark\"").unwrap();
        assert!(build_batch(&claude, &off, key).unwrap().is_none());
    }

    #[cfg(all(feature = "tick-model", feature = "openai"))]
    #[test]
    fn the_tick_model_comes_from_the_config_and_needs_a_key() {
        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "vendor/big",
        ]);
        let config = littleguy_core::Config::parse(
            "owner = \"mark\"\n[model]\ntick_name = \"vendor/cheap\"",
        )
        .unwrap();
        let set = with_model(&args, &config.model);
        assert_eq!(set.tick_model_name.as_deref(), Some("vendor/cheap"));
        assert_eq!(
            set.model_name.as_deref(),
            Some("vendor/big"),
            "the chat model stays"
        );
        let db = Path::new("/d/lg.db");
        let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
        let tick = build_tick(&set, db, key).unwrap().unwrap();
        assert_eq!(tick.model_id(), Some("openrouter:vendor/cheap"));
        assert!(
            build_tick(&args, db, key).unwrap().is_none(),
            "no tick model"
        );
        let error = format!("{:#}", build_tick(&set, db, |_| None).err().unwrap());
        assert!(error.contains("[model] tick_name"), "{error}");
        assert!(error.contains("--tick-model-name"), "{error}");
    }

    /// The effort that a tick model sends is its own key, never the one of
    /// the main model (issue #535).
    #[cfg(all(feature = "tick-model", feature = "openai"))]
    #[test]
    fn the_tick_model_thinks_as_tick_reasoning_says() {
        let key = |_: &str| Some(String::from("k"));
        let db = Path::new("/d/lg.db");
        let built = |provider: &str, model: &str| {
            let args = serve_args(&["lg", "serve", "--model", provider, "--model-name", "v/big"]);
            let text = format!("owner = \"mark\"\n[model]\n{model}");
            let config = littleguy_core::Config::parse(&text).unwrap();
            build_tick(&with_model(&args, &config.model), db, key)
                .map(|tick| format!("{:?}", tick.unwrap()))
                .map_err(|error| format!("{error:#}"))
        };
        let own = built("openai", "tick_name = \"v/cheap\"\nreasoning = \"high\"").unwrap();
        assert!(own.contains("reasoning: None"), "{own}");
        let set = "tick_name = \"v/cheap\"\nreasoning = \"high\"\ntick_reasoning = \"low\"";
        let low = built("openai", set).unwrap();
        assert!(low.contains("reasoning: Some(Low)"), "{low}");
        // An effort that applies to nothing fails, and names its key.
        let alone = built("openai", "tick_reasoning = \"low\"").unwrap_err();
        assert!(alone.contains("needs a tick model"), "{alone}");
        let claude = "tick_name = \"cheap\"\ntick_reasoning = \"none\"";
        let claude = built("claude", claude).unwrap_err();
        assert!(claude.contains("[model] tick_reasoning"), "{claude}");
        assert!(claude.contains("provider claude"), "{claude}");
    }

    #[cfg(all(feature = "tick-model", feature = "batch"))]
    #[test]
    fn the_batches_think_as_the_tick_model_does() {
        let config =
            littleguy_core::Config::parse("owner = \"mark\"\n[model]\nbatch = \"unattended\"")
                .unwrap();
        let key = |_: &str| Some(String::from("k"));
        let mut args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "vendor/big",
            "--reasoning",
            "high",
        ]);
        let live = |args: &ServeArgs| {
            format!(
                "{:?}",
                build_batch(args, &config, key).unwrap().unwrap().live
            )
        };
        assert!(live(&args).contains("reasoning: Some(High)"));
        args.tick_model_name = Some(String::from("vendor/cheap"));
        assert!(live(&args).contains("reasoning: None"));
        args.tick_reasoning = Some(ReasoningChoice::Low);
        assert!(live(&args).contains("reasoning: Some(Low)"));
    }

    #[cfg(all(feature = "tick-model", feature = "batch"))]
    #[test]
    fn the_batches_name_the_tick_model() {
        let config =
            littleguy_core::Config::parse("owner = \"mark\"\n[model]\nbatch = \"unattended\"")
                .unwrap();
        let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
        let mut args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "vendor/big",
        ]);
        let plan = build_batch(&args, &config, key).unwrap().unwrap();
        assert_eq!(plan.live.model_id(), Some("openrouter:vendor/big"));
        args.tick_model_name = Some(String::from("vendor/cheap"));
        let plan = build_batch(&args, &config, key).unwrap().unwrap();
        assert_eq!(plan.live.model_id(), Some("openrouter:vendor/cheap"));
        // The council keeps the main model: the tick model never votes.
        #[cfg(feature = "council")]
        {
            let council = plan.council.as_ref().map(AgentModel::model_id);
            assert_eq!(council, Some(Some("openrouter:vendor/big")));
            args.council_model_name = Some(String::from("vendor/voter"));
            let plan = build_batch(&args, &config, key).unwrap().unwrap();
            let council = plan.council.as_ref().map(AgentModel::model_id);
            assert_eq!(council, Some(Some("openrouter:vendor/voter")));
        }
    }

    #[cfg(feature = "tick-model")]
    #[test]
    fn a_tick_model_with_a_smaller_window_gets_a_warning() {
        let live = Some(window::Window {
            tokens: 200_000,
            source: window::Source::OpenRouter,
        });
        let listed: std::collections::HashMap<String, u64> = [
            (String::from("vendor/small"), 128_000),
            (String::from("vendor/wide"), 1_000_000),
        ]
        .into();
        let note = tick_window_note(live, Some("vendor/small"), Some(&listed)).unwrap();
        assert!(note.contains("128000") && note.contains("200000"), "{note}");
        assert_eq!(
            tick_window_note(live, Some("vendor/wide"), Some(&listed)),
            None
        );
        assert_eq!(
            tick_window_note(live, Some("vendor/unknown-xyz"), Some(&listed)),
            None,
            "an unknown window is a guess, so no warning"
        );
        assert_eq!(tick_window_note(live, None, Some(&listed)), None);
        assert_eq!(
            tick_window_note(None, Some("vendor/small"), Some(&listed)),
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_rejects_a_long_socket_before_loading_the_config() {
        let args = serve_args(&["lg", "serve", "--config", "/missing/lg.toml"]);
        let socket = PathBuf::from("x".repeat(256));
        let error = serve(socket.clone(), args, &Env::default())
            .await
            .unwrap_err();
        let note = error.to_string();
        assert!(
            note.contains("--socket") && note.contains(&socket.display().to_string()),
            "{note}"
        );
    }

    pub fn serve_args(words: &[&str]) -> ServeArgs {
        let cli = Cli::try_parse_from(words).unwrap();
        match cli.command {
            Command::Serve(args) => args,
            _ => panic!("not serve"),
        }
    }

    #[cfg(feature = "claude")]
    #[test]
    fn the_claude_model_needs_a_key() {
        let args = serve_args(&["lg", "serve", "--model", "claude"]);
        let db = Path::new("/d/lg.db");
        let error = build_model(&args, db, |_| None).err().unwrap();
        assert!(error.to_string().contains(API_KEY_VAR));
        assert!(build_model(&args, db, |_| Some(String::from("  "))).is_err());
    }

    #[cfg(feature = "claude")]
    #[test]
    fn the_claude_model_takes_its_name_and_endpoint() {
        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "claude",
            "--model-name",
            "claude-sonnet-5-5",
            "--claude-endpoint",
            "http://127.0.0.1:1/v1/messages",
        ]);
        let model = build_model(&args, Path::new("/d/lg.db"), |_| Some(String::from("k"))).unwrap();
        assert_eq!(model.model_id(), Some("claude-sonnet-5-5"));
        let args = serve_args(&["lg", "serve", "--model", "claude"]);
        let model = build_model(&args, Path::new("lg.db"), |_| Some(String::from("k"))).unwrap();
        assert_eq!(
            model.model_id(),
            Some("claude-opus-5-5+effort:high+fallbacks:default")
        );
    }

    #[test]
    fn the_old_claude_model_flag_still_works() {
        let args = serve_args(&["lg", "serve", "--claude-model", "x"]);
        assert_eq!(args.model_name.as_deref(), Some("x"));
    }

    #[cfg(feature = "chatgpt-plan")]
    #[test]
    fn a_chatgpt_plan_with_a_base_url_calls_the_relay_with_its_token() {
        let db = Path::new("/d/lg.db");
        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "chatgpt-plan",
            "--model-name",
            "gpt-plan",
            "--base-url",
            "https://zerg.example.com/llm/chatgpt-plan/v1",
        ]);
        let token = |var: &str| (var == "LG_CHATGPT_PLAN_TOKEN").then(|| String::from("mcp"));
        let model = build_model(&args, db, token).unwrap();
        assert_eq!(model.model_id(), Some("chatgpt-plan:gpt-plan"));
        // A model key is not the relay token, and a plan never falls back
        // to an API key.
        let keys = |var: &str| (var == "OPENAI_API_KEY").then(|| String::from("sk"));
        let error = build_model(&args, db, keys).err().unwrap();
        assert!(
            error.to_string().contains("LG_CHATGPT_PLAN_TOKEN"),
            "{error}"
        );
        let blank = |_: &str| Some(String::from(" "));
        assert!(build_model(&args, db, blank).is_err());
        let nameless = serve_args(&[
            "lg",
            "serve",
            "--model",
            "chatgpt-plan",
            "--base-url",
            "https://zerg.example.com/llm/chatgpt-plan/v1",
        ]);
        let error = build_model(&nameless, db, token).err().unwrap();
        assert!(error.to_string().contains("--model-name"), "{error}");
    }

    #[cfg(feature = "openai")]
    #[test]
    fn openai_and_openrouter_read_their_own_key_and_need_a_name() {
        let only =
            |wanted: &'static str| move |var: &str| (var == wanted).then(|| String::from("k"));
        let db = Path::new("/d/lg.db");
        let args = serve_args(&["lg", "serve", "--model", "openai", "--model-name", "gpt-x"]);
        let model = build_model(&args, db, only("OPENAI_API_KEY")).unwrap();
        assert_eq!(model.model_id(), Some("openai:gpt-x"));
        let error = build_model(&args, db, only("OPENROUTER_API_KEY"))
            .err()
            .unwrap();
        assert!(error.to_string().contains("OPENAI_API_KEY"));

        let args = serve_args(&[
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
            "--base-url",
            "http://127.0.0.1:1/v1",
        ]);
        let model = build_model(&args, db, only("OPENROUTER_API_KEY")).unwrap();
        assert_eq!(model.model_id(), Some("openrouter:a/b"));

        let nameless = serve_args(&["lg", "serve", "--model", "openrouter"]);
        let error = build_model(&nameless, db, only("OPENROUTER_API_KEY"))
            .err()
            .unwrap();
        assert!(error.to_string().contains("--model-name"));
    }

    /// A model error names the `[model]` key beside the flag. An owner
    /// who sets only the config then knows what to change (issue 171).
    #[cfg(feature = "openai")]
    #[test]
    fn a_model_error_names_the_config_key_and_the_flag() {
        let args = serve_args(&["lg", "serve", "--model", "offline"]);
        let db = Path::new("/d/lg.db");
        let pick = |text: &str| {
            let config =
                littleguy_core::Config::parse(&format!("owner = \"mark\"\n[model]\n{text}"))
                    .unwrap();
            with_model(&args, &config.model)
        };
        let fail = |args: &ServeArgs, key: Option<&str>| {
            let key = key.map(str::to_owned);
            format!(
                "{:#}",
                build_model(args, db, |_| key.clone()).err().unwrap()
            )
        };
        let nameless = fail(&pick("provider = \"openai\""), Some("k"));
        assert!(nameless.contains("[model] name"), "{nameless}");
        assert!(nameless.contains("--model-name"), "{nameless}");
        let keyless = fail(&pick("provider = \"openai\"\nname = \"gpt-x\""), None);
        assert!(keyless.contains("OPENAI_API_KEY"), "{keyless}");
        assert!(keyless.contains("[model] provider"), "{keyless}");
    }

    #[test]
    fn the_prefix_cache_ttl_flag_takes_an_hour_or_five_minutes() {
        let args = serve_args(&["lg", "serve", "--prefix-cache-ttl", "5m"]);
        assert_eq!(args.prefix_cache_ttl, Some(CacheTtlChoice::FiveMinutes));
        let args = serve_args(&["lg", "serve", "--prefix-cache-ttl", "1h"]);
        assert_eq!(args.prefix_cache_ttl, Some(CacheTtlChoice::OneHour));
        assert!(Cli::try_parse_from(["lg", "serve", "--prefix-cache-ttl", "2h"]).is_err());
        assert_eq!(
            littleguy_models::CacheTtl::from(CacheTtlChoice::FiveMinutes),
            littleguy_models::CacheTtl::FiveMinutes
        );
        #[cfg(any(feature = "claude", feature = "openai"))]
        assert_eq!(
            prefix_ttl(&serve_args(&["lg", "serve"])),
            littleguy_models::CacheTtl::OneHour
        );
    }

    #[test]
    fn the_offline_model_takes_no_reasoning() {
        let args = serve_args(&["lg", "serve", "--reasoning", "low"]);
        assert_eq!(args.reasoning, Some(ReasoningChoice::Low));
        let error = build_model(&args, Path::new("/d/lg.db"), |_| None)
            .err()
            .unwrap();
        assert!(error.to_string().contains("provider offline"), "{error}");
        assert!(error.to_string().contains("[model] reasoning"), "{error}");
        assert!(Cli::try_parse_from(["lg", "serve", "--reasoning", "lots"]).is_err());
        #[cfg(feature = "openai")]
        {
            let args = serve_args(&[
                "lg",
                "serve",
                "--model",
                "openrouter",
                "--model-name",
                "a/b",
                "--reasoning",
                "none",
            ]);
            let key = |var: &str| (var == "OPENROUTER_API_KEY").then(|| String::from("k"));
            assert!(build_model(&args, Path::new("/d/lg.db"), key).is_ok());
        }
    }

    #[cfg(feature = "slack")]
    #[test]
    fn slack_runs_over_a_socket_or_over_the_hooks() {
        use daemon::SlackLink;
        let args = serve_args(&["lg", "serve"]);
        let with = |vars: &'static [&'static str]| {
            move |var: &str| vars.contains(&var).then(|| String::from("t"))
        };
        let link = |vars, hooks| slack_link(&args, with(vars), hooks).unwrap();
        assert!(link(&[], true).is_none());
        assert!(link(&[SLACK_BOT_VAR], true).is_none());
        assert!(link(&[SLACK_APP_VAR], true).is_none());
        assert!(link(&[SLACK_SECRET_VAR], true).is_none());
        assert!(slack_link(&args, with(&[SLACK_APP_VAR, SLACK_SECRET_VAR]), true).is_err());
        assert!(
            slack_link(&args, |_| Some(String::from(" ")), true)
                .unwrap()
                .is_none()
        );

        let socket = link(&[SLACK_BOT_VAR, SLACK_APP_VAR], false).unwrap();
        let SlackLink::Socket(api) = socket else {
            panic!("not Socket Mode");
        };
        assert!(format!("{api:?}").contains(slack::API_BASE));

        // The Events API needs the hooks, since Slack calls them.
        assert!(link(&[SLACK_BOT_VAR, SLACK_SECRET_VAR], false).is_none());
        let events = link(&[SLACK_BOT_VAR, SLACK_SECRET_VAR], true).unwrap();
        assert!(matches!(events, SlackLink::Events { .. }));
        assert!(!format!("{events:?}").contains("\"t\""));

        let both = slack_link(
            &args,
            with(&[SLACK_BOT_VAR, SLACK_APP_VAR, SLACK_SECRET_VAR]),
            true,
        );
        let error = both.err().unwrap().to_string();
        assert!(error.contains("not both"), "{error}");

        let args = serve_args(&["lg", "serve", "--slack-api", "http://127.0.0.1:1/api"]);
        let socket = slack_link(&args, with(&[SLACK_BOT_VAR, SLACK_APP_VAR]), false)
            .unwrap()
            .unwrap();
        assert!(format!("{socket:?}").contains("127.0.0.1:1"));
    }

    #[cfg(feature = "discord")]
    #[test]
    fn discord_runs_only_with_a_token() {
        let args = serve_args(&["lg", "serve"]);
        assert!(discord_link(&args, |_| None).is_none());
        assert!(discord_link(&args, |_| Some(String::from(" "))).is_none());
        let link = discord_link(&args, |var| {
            (var == DISCORD_TOKEN_VAR).then(|| String::from("secret-token"))
        })
        .unwrap();
        assert_eq!(link.gateway_url, discord::GATEWAY);
        assert!(!format!("{link:?}").contains("secret-token"));
        let args = serve_args(&[
            "lg",
            "serve",
            "--discord-api",
            "http://127.0.0.1:1/api",
            "--discord-gateway",
            "ws://127.0.0.1:1",
        ]);
        let link = discord_link(&args, |_| Some(String::from("t"))).unwrap();
        assert_eq!(link.gateway_url, "ws://127.0.0.1:1");
    }

    #[test]
    fn a_model_of_a_missing_feature_names_the_feature() {
        let db = Path::new("/d/lg.db");
        let key = |_: &str| Some(String::from("k"));
        for (model, feature) in [
            ("claude", "claude"),
            ("openai", "openai"),
            ("openrouter", "openai"),
        ] {
            let args = serve_args(&["lg", "serve", "--model", model, "--model-name", "m"]);
            let built = build_model(&args, db, key);
            if features::has(feature) {
                assert!(built.is_ok(), "{model}");
            } else {
                let error = built.err().unwrap().to_string();
                assert!(error.contains(&format!("`{feature}` feature")), "{error}");
            }
        }
    }

    #[test]
    fn a_token_of_a_missing_service_turns_nothing_on() {
        let args = serve_args(&["lg", "serve"]);
        let links = links(
            &args,
            |var| (var != SLACK_SECRET_VAR).then(|| String::from("t")),
            false,
            None,
        )
        .unwrap();
        #[cfg(feature = "discord")]
        assert!(links.discord.is_some());
        #[cfg(feature = "slack")]
        assert!(links.slack.is_some());
        let _ = links;
    }

    #[cfg(feature = "chat-relay")]
    #[test]
    fn a_relay_runs_both_services_and_refuses_a_native_bot() {
        let args = serve_args(&["lg", "serve"]);
        let relay = littleguy_core::ChatRelayConfig {
            url: String::from("https://zerg.example/chat/v1"),
            bearer_env: String::from("ZERG_MCP_TOKEN"),
        };
        let only_bearer = |var: &str| (var == "ZERG_MCP_TOKEN").then(|| String::from("t"));
        let on = links(&args, only_bearer, true, Some(&relay)).unwrap();
        assert!(relayed(&on), "{on:?}");
        #[cfg(feature = "discord")]
        assert!(on.discord.is_none());
        #[cfg(feature = "slack")]
        assert!(on.slack.is_none());
        for var in NATIVE_CHAT_VARS {
            let error = links_error(&args, &relay, var);
            assert!(error.contains(var), "{error}");
        }
        let missing = links(&args, |_| None, true, Some(&relay))
            .unwrap_err()
            .to_string();
        assert!(missing.contains("set ZERG_MCP_TOKEN"), "{missing}");
        let plain = links(&args, |_| None, true, None).unwrap();
        assert!(!relayed(&plain));
    }

    /// The error of a relay when `native` is set beside its bearer.
    #[cfg(feature = "chat-relay")]
    fn links_error(
        args: &ServeArgs,
        relay: &littleguy_core::ChatRelayConfig,
        native: &str,
    ) -> String {
        let key = |var: &str| (var == native || var == "ZERG_MCP_TOKEN").then(|| String::from("t"));
        links(args, key, true, Some(relay)).unwrap_err().to_string()
    }

    #[test]
    fn the_cli_parses_the_pairing_commands() {
        let cli = Cli::try_parse_from(["lg", "pair", "ABCD-1234"]).unwrap();
        assert!(matches!(cli.command, Command::Pair { ref code } if code == "ABCD-1234"));
        let cli = Cli::try_parse_from(["lg", "pairs"]).unwrap();
        assert!(matches!(cli.command, Command::Pairs));
        let cli = Cli::try_parse_from(["lg", "connect", "google"]).unwrap();
        assert!(
            matches!(cli.command, Command::Connect { ref integration } if integration == "google")
        );
        let cli = Cli::try_parse_from(["lg", "threads", "archive", "3"]).unwrap();
        let Command::Threads { command } = cli.command else {
            panic!("not threads");
        };
        let third = littleguy_core::SubthreadId::new(3).unwrap();
        assert_eq!(
            threads_command::ThreadsCommand::request(command),
            Request::SubthreadArchive { thread: third }
        );
        assert!(Cli::try_parse_from(["lg", "threads", "archive", "0"]).is_err());
        #[cfg(feature = "thread-resend")]
        for (words, thread) in [
            (vec!["lg", "threads", "resend"], None),
            (vec!["lg", "threads", "resend", "3"], Some(third)),
        ] {
            let Command::Threads { command } = Cli::try_parse_from(words).unwrap().command else {
                panic!("not threads");
            };
            assert_eq!(
                threads_command::ThreadsCommand::request(command),
                Request::SubthreadResend {
                    thread,
                    message: None
                }
            );
        }
        let cli = Cli::try_parse_from(["lg", "threads", "send", "3", "ship", "it"]).unwrap();
        let Command::Threads { command } = cli.command else {
            panic!("not threads");
        };
        assert!(matches!(
            threads_command::ThreadsCommand::request(command),
            Request::Chat { text, .. } if text.contains("#3") && text.ends_with(" ship it")
        ));
        let cli = Cli::try_parse_from(["lg", "chat", "hi", "--thread", "3"]).unwrap();
        assert!(
            matches!(cli.command, Command::Chat(ChatArgs { thread: Some(id), .. }) if id == third)
        );
        let cli = Cli::try_parse_from(["lg", "connections"]).unwrap();
        assert!(matches!(cli.command, Command::Connections));
        let cli = Cli::try_parse_from(["lg", "disconnect", "google", "c-1"]).unwrap();
        assert!(
            matches!(cli.command, Command::Disconnect { ref connection, .. } if connection == "c-1")
        );
        let cli = Cli::try_parse_from(["lg", "unpair", "discord:1"]).unwrap();
        assert!(matches!(cli.command, Command::Unpair { ref sender } if sender == "discord:1"));
    }

    #[test]
    fn the_offline_model_is_the_default() {
        let args = serve_args(&["lg", "serve"]);
        let model = build_model(&args, Path::new("/d/lg.db"), |_| None).unwrap();
        assert_eq!(model.model_id(), Some("littleguy-offline-1"));
    }

    #[test]
    fn an_explicit_config_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mine.toml");
        std::fs::write(&path, "owner = \"explicit\"").unwrap();
        let config = load_config(Some(&path), &Env::default()).unwrap();
        assert_eq!(config.owner.as_str(), "explicit");
    }

    #[test]
    fn the_default_config_file_is_read_when_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("littleguy").join("lg.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "owner = \"default\"\nwindow = 3").unwrap();
        let env = Env {
            config_home: Some(dir.path().to_path_buf()),
            ..Env::default()
        };
        let config = load_config(None, &env).unwrap();
        assert_eq!(config.owner.as_str(), "default");
        assert_eq!(config.window, 3);
    }

    /// Issue 123: a file that names no owner takes `$USER`. A missing file
    /// does the same.
    #[test]
    fn a_config_without_owner_takes_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("littleguy").join("lg.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "system = \"hi\"\n").unwrap();
        let env = Env {
            config_home: Some(dir.path().to_path_buf()),
            user: Some(String::from("snag")),
            ..Env::default()
        };
        let config = load_config(None, &env).unwrap();
        assert_eq!(config.owner.as_str(), "snag");
        assert_eq!(config.system, "hi");
        let config = load_config(Some(&file), &env).unwrap();
        assert_eq!(config.owner.as_str(), "snag");
        // A named owner wins over `$USER`.
        std::fs::write(&file, "owner = \"mark\"\n").unwrap();
        assert_eq!(load_config(None, &env).unwrap().owner.as_str(), "mark");
    }

    #[test]
    fn a_config_without_owner_and_no_user_gives_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lg.toml");
        std::fs::write(&path, "system = \"hi\"\n").unwrap();
        let error = load_config(Some(&path), &Env::default()).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("there is no owner"), "{text}");
    }

    #[test]
    fn with_no_config_file_the_owner_is_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            config_home: Some(dir.path().to_path_buf()),
            ..Env::default()
        };
        let error = format!("{:#}", load_config(None, &env).unwrap_err());
        assert!(error.contains("there is no owner"), "{error}");
        let env = Env {
            user: Some(String::from("snag")),
            ..env
        };
        let config = load_config(None, &env).unwrap();
        assert_eq!(
            config,
            Config::for_owner(littleguy_core::OwnerName::new("snag").unwrap())
        );
    }

    #[test]
    fn the_folders_of_the_config_are_placed_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lg.toml");
        std::fs::write(
            &path,
            "owner = \"qa\"\n[sandbox]\nbackend = \"process\"\n\
             [scripts]\ndir = \"scripts\"\n[skills]\ndir = \"~/notes/skills\"",
        )
        .unwrap();
        let env = Env {
            home: Some(PathBuf::from("/home/qa")),
            ..Env::default()
        };
        let folder = config_folder(Some(&path), &env);
        assert_eq!(folder.as_deref(), Some(dir.path()));
        let config = serve_config(Some(&path), &env, folder.as_deref()).unwrap();
        assert_eq!(
            config.skills.dir,
            Some(PathBuf::from("/home/qa/notes/skills"))
        );
        assert_eq!(
            config.scripts.unwrap().dir,
            Some(dir.path().join("scripts"))
        );
        // With no HOME, `~` fails the start and names the key. Other
        // commands read the config as it is.
        assert!(load_config(Some(&path), &Env::default()).is_ok());
        let error = serve_config(Some(&path), &Env::default(), folder.as_deref()).unwrap_err();
        assert!(
            format!("{error:#}").contains("[skills] dir starts with `~`"),
            "{error:#}"
        );
    }

    /// For the text of `LG_CONFIG_TOML`, the config folder is the data
    /// folder. The file is beside the database, so its folder is not the
    /// config folder (issue #163).
    #[test]
    fn the_folders_of_the_config_text_start_at_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            data_home: Some(dir.path().to_path_buf()),
            config_text: Some(String::from(
                "owner = \"qa\"\n[sandbox]\nbackend = \"process\"\n[scripts]\ndir = \"scripts\"\n",
            )),
            ..Env::default()
        };
        let data = dir.path().join("littleguy");
        let folder = config_folder(None, &env);
        assert_eq!(folder.as_deref(), Some(data.as_path()));
        let config = serve_config(None, &env, folder.as_deref()).unwrap();
        assert_eq!(config.scripts.unwrap().dir, Some(data.join("scripts")));
        let db = dir.path().join("other").join("lg.db");
        assert_eq!(
            config_file(None, &env, &db),
            Some(dir.path().join("other").join("lg.env.toml"))
        );
    }

    #[test]
    fn a_bad_explicit_config_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.toml");
        std::fs::write(&path, "owner = 3").unwrap();
        assert!(load_config(Some(&path), &Env::default()).is_err());
    }

    #[test]
    fn the_cli_parses_serve_and_chat() {
        let cli = Cli::try_parse_from(["lg", "--socket", "/s", "chat", "hi", "--message-id", "m"])
            .unwrap();
        assert_eq!(cli.socket, Some(PathBuf::from("/s")));
        assert!(matches!(cli.command, Command::Chat(ChatArgs { ref text, .. }) if text == "hi"));
        let cli = Cli::try_parse_from(["lg", "serve", "--db", "/d"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Serve(ServeArgs {
                model: ModelChoice::Offline,
                ..
            })
        ));
    }

    fn run_args(words: &[&str]) -> one_shot::RunArgs {
        match Cli::try_parse_from(words).unwrap().command {
            Command::Run(args) => *args,
            other => panic!("not run: {other:?}"),
        }
    }

    /// A trial of the metaskill asks for a task skill in each op (ADR
    /// `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    #[test]
    fn the_cli_parses_a_trial_of_the_metaskill() {
        let args = run_args(&["lg", "run", "--trial", "--task-skill", "-"]);
        assert!(args.trial);
        assert!(args.task_skill);
        assert!(!run_args(&["lg", "run", "-"]).task_skill);
        let args = run_args(&["lg", "run", "--trial", "--shelf", "-"]);
        assert!(args.shelf && !args.task_skill);
        assert!(
            Cli::try_parse_from(["lg", "run", "--task-skill", "--shelf", "-"]).is_err(),
            "a trial is one mode or the other"
        );
    }

    /// A trial of a lesson draft passes its `_meta` fields to each MCP
    /// call (ADR `lessons-prove-their-gain`). They need `--trial`, and a
    /// field of the trace context is refused at the parse.
    #[test]
    fn the_cli_parses_the_meta_of_a_lesson_trial() {
        let args = run_args(&[
            "lg",
            "run",
            "--trial",
            "--mcp-meta",
            "zerg.dev/arm=a.b=",
            "--mcp-meta=k=-v",
            "-",
        ]);
        assert_eq!(args.mcp_meta, ["zerg.dev/arm=a.b=", "k=-v"]);
        assert_eq!(run_args(&["lg", "run", "-"]).mcp_meta, Vec::<String>::new());
        for words in [
            &["lg", "run", "--mcp-meta", "k=v", "-"][..],
            &["lg", "run", "--trial", "--mcp-meta", "traceparent=x", "-"],
            &["lg", "run", "--trial", "--mcp-meta", "novalue", "-"],
            &["lg", "run", "--trial", "--mcp-meta", "k=", "-"],
        ] {
            assert!(Cli::try_parse_from(words).is_err(), "{words:?}");
        }
    }

    #[test]
    fn the_cli_parses_run_with_the_flags_of_serve() {
        let args = run_args(&[
            "lg",
            "run",
            "--model",
            "openai",
            "--model-name",
            "m",
            "--base-url",
            "http://meter/v1",
            "--reasoning",
            "high",
            "--config",
            "/c.toml",
            "--db",
            "/d.db",
            "--message-id",
            "task-7",
            "--timeout",
            "600",
            "--max-steps",
            "40",
            "fix the bug",
        ]);
        assert_eq!(args.task, "fix the bug");
        assert_eq!(args.serve.model, ModelChoice::OpenAi);
        assert_eq!(args.serve.model_name.as_deref(), Some("m"));
        assert_eq!(args.serve.base_url.as_deref(), Some("http://meter/v1"));
        assert_eq!(args.serve.reasoning, Some(ReasoningChoice::High));
        assert_eq!(args.serve.config, Some(PathBuf::from("/c.toml")));
        assert_eq!(args.serve.db, Some(PathBuf::from("/d.db")));
        assert_eq!(args.message_id.as_deref(), Some("task-7"));
        assert_eq!(args.timeout, Some(600));
        assert_eq!(args.max_steps, Some(40));
    }

    #[test]
    fn run_takes_a_dash_and_a_task_that_starts_with_a_hyphen() {
        assert_eq!(run_args(&["lg", "run", "-"]).task, "-");
        let args = run_args(&["lg", "run", "--timeout", "5", "-- task text"]);
        assert_eq!(args.task, "-- task text");
        assert_eq!(args.timeout, Some(5));
        assert_eq!(
            run_args(&["lg", "run", "--", "--help me"]).task,
            "--help me"
        );
        let args = run_args(&["lg", "run", "hi"]);
        assert_eq!(args.serve.model, ModelChoice::Offline);
        assert_eq!((args.timeout, args.max_steps), (None, None));
    }

    #[test]
    fn run_needs_a_task_and_a_timeout_of_a_second_or_more() {
        assert!(Cli::try_parse_from(["lg", "run"]).is_err());
        assert!(Cli::try_parse_from(["lg", "run", "--timeout", "0", "hi"]).is_err());
        assert!(Cli::try_parse_from(["lg", "run", "--max-steps", "0", "hi"]).is_err());
    }

    #[cfg(feature = "trajectory")]
    #[test]
    fn run_takes_a_trajectory_file() {
        let args = run_args(&["lg", "run", "--trajectory", "/logs/agent/t.json", "hi"]);
        assert_eq!(args.trajectory, Some(PathBuf::from("/logs/agent/t.json")));
    }
}
