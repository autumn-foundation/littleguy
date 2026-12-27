//! `lg run`: one task in this process, then exit (ADR
//! `one-task-from-the-command-line`).
//!
//! A harness such as Harbor calls one shell command per task, then reads
//! the trajectory file. `lg run` opens the daemon in its own process, sends
//! the task as one message, drives the op to its end, prints the answer and
//! exits. It binds no socket, serves no page and starts no chat, camel
//! route, San Mateo, config watcher or ticker. By default it runs on a
//! fresh database in a private temp folder, so each task starts a new
//! conversation and leaves nothing behind.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use autumn_harvest_agent::{AgentState, AgentStop};
use littleguy_core::Config;
use littleguy_core::mcp_meta::McpMeta;

use crate::paths::Env;
use crate::protocol::{ConnectNeed, Request, Response};
use crate::{ServeArgs, client, daemon, house_keys};

/// The owner of a task with no config file and no `USER`.
pub const DEFAULT_OWNER: &str = "lg";

/// The arguments of `lg run`.
#[derive(Debug, clap::Args)]
// `LG_DB` names the database of `lg serve`. A task reads only `--db`, so
// it never lands in the conversation of the owner by accident.
#[command(mut_arg("db", |db| db.env(None::<&str>).help(
    "The database. Defaults to a fresh one in a private temp folder, which goes at the end. \
     `LG_DB` does not apply"
)))]
pub struct RunArgs {
    /// The model, the config and the database, as `lg serve` takes them.
    #[command(flatten)]
    pub serve: ServeArgs,
    /// The task, as one message to the assistant. `-` reads it from stdin.
    #[arg(allow_hyphen_values = true)]
    pub task: String,
    /// The message id of the task. It names the session of the trajectory.
    /// On the same `--db`, a second run with the same id runs nothing.
    /// The id takes at most 121 bytes.
    #[arg(long)]
    pub message_id: Option<String>,
    /// Write the trajectory of the task to this file, in ATIF, also when
    /// the task fails or times out.
    #[cfg(feature = "trajectory")]
    #[arg(long)]
    pub trajectory: Option<PathBuf>,
    /// The most seconds that the op of the task takes, each model call and
    /// each tool call included. A task past it stops and fails, and the
    /// code that it runs dies.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout: Option<u64>,
    /// The most tool rounds of the task. It wins over `max_steps` of the
    /// config.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub max_steps: Option<u32>,
    /// Run the task as an eval trial of a skill (ADR
    /// `a-skill-proves-its-gain`): every run may only read, and a section
    /// that `lg run` does not start is dropped rather than refused.
    #[arg(long)]
    pub trial: bool,
    /// The skills folder of the task. It wins over `[skills] dir`.
    #[arg(long)]
    pub skills_dir: Option<PathBuf>,
    /// The folder that relative paths of the config start from, in place
    /// of the folder of `--config`. A trial reads a copy of the config of
    /// its daemon, and the paths keep the folder of the original.
    #[arg(long)]
    pub config_folder: Option<PathBuf>,
    /// Give each op a task skill, written from the metaskill of the skills
    /// folder, with no gate to ask. An eval trial of an edit of the
    /// metaskill uses it (ADR `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    #[arg(long)]
    pub task_skill: bool,
    /// Keep the shelf of skills and write no task skill, whatever the mode
    /// of the agent. The shelf arm of a comparison of the skill modes uses
    /// it (ADR `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    #[arg(long, conflicts_with = "task_skill")]
    pub shelf: bool,
    /// Run the task under this overlay JSON file, with the skills of the
    /// skills folder. A trial of the prompt optimizer uses it (ADR
    /// `a-prompt-edit-proves-itself`). It needs a `[refine]` section.
    #[cfg(feature = "prompt-optimizer")]
    #[arg(long)]
    pub overlay: Option<PathBuf>,
    /// Add `KEY=VALUE` to the `_meta` of each MCP tool call of the task,
    /// beside the trace context. It repeats. A trial of a lesson draft of
    /// zerg uses it, and the gateway of zerg reads it (ADR
    /// `lessons-prove-their-gain`). It needs `--trial`. A key of the trace
    /// context, such as `traceparent`, is refused.
    #[arg(
        long = "mcp-meta",
        value_name = "KEY=VALUE",
        requires = "trial",
        value_parser = meta_pair
    )]
    pub mcp_meta: Vec<String>,
}

/// Checks one `--mcp-meta` field, so a bad one fails the parse.
fn meta_pair(text: &str) -> Result<String, String> {
    McpMeta::from_pairs([text])
        .map(|_| text.to_owned())
        .map_err(|error| error.to_string())
}

/// The fields of each `--mcp-meta` of `args`.
///
/// # Errors
///
/// Returns an error when a key comes twice, or a field is refused.
fn mcp_meta_of(args: &RunArgs) -> Result<McpMeta> {
    McpMeta::from_pairs(args.mcp_meta.iter().map(String::as_str))
        .map_err(|error| anyhow::anyhow!("--mcp-meta: {error}"))
}

/// Runs one task. Returns whether the op ended with an answer.
///
/// A task that `--timeout` or a signal cuts ends the process here, with
/// status 1 or the status of the signal, after it killed the processes
/// that it started, wrote the trajectory and sent its telemetry. A task
/// that returns sends its telemetry within the same bound, and a signal
/// meanwhile ends the process with the status of the signal.
///
/// # Errors
///
/// Returns an error when the task cannot start: a bad config, a section
/// that `lg run` does not start, a missing key, or a database that another
/// daemon holds. A task that starts and fails is `Ok(false)`.
pub async fn run(args: RunArgs, env: &Env) -> Result<bool> {
    // The children that a wrapper started before it became `lg` are not
    // the processes of the task. So no sweep kills them.
    let inherited = stop::Inherited::take();
    let task = task_text(&args.task, std::io::stdin().lock())?;
    // A bad id fails the start, not the op.
    let key = client::message_key(args.message_id.clone())?;
    // So does a task that no message holds.
    crate::message_cap::check(&task, &key)?;
    let mcp_meta = mcp_meta_of(&args)?;
    // `apply_flags` runs after `run_config`. So a relative `--skills-dir`
    // starts at the working folder.
    let RunConfig { mut config, folder } = run_config(
        args.serve.config.as_deref(),
        args.config_folder.as_deref(),
        env,
    )?;
    crate::features::check(&config)?;
    if args.trial {
        drop_unstarted(&mut config);
    }
    refuse_unstarted(&config)?;
    apply_flags(&mut config, &args);
    let overlay = overlay_text(&args)?;
    let place = Place::new(args.serve.db.clone())?;
    // The exporters send what waits at each way out of the task from here,
    // within a bound.
    let telemetry = crate::start_telemetry(&config)?;
    // From here a signal stops the task, and the task cleans up first.
    let mut alarm = stop::Alarm::listen();
    // The model comes from the config, then the flags, as for `lg serve`.
    let serve = crate::with_model(&args.serve, &config.model);
    let uid = crate::system::uid();
    let daemon = tokio::select! {
        opened = open_caught_up(&config, folder.as_deref(), &serve, &place.db, uid, trial_of(&args, mcp_meta), overlay.as_deref()) => opened,
        signal = alarm.next() => {
            stop::kill_children(&inherited);
            eprintln!("lg run: {} stopped the task before it began", signal.name());
            drop(place);
            stop::leave(signal.status(), telemetry);
        }
    };
    let daemon = match daemon {
        Ok(daemon) => daemon,
        Err(error) => {
            // An MCP server may have started before the step that failed.
            stop::kill_children(&inherited);
            drop(place);
            stop::send_telemetry(telemetry, &mut alarm).await;
            return Err(error);
        }
    };
    let agent = daemon.assistant().as_str().to_owned();
    let message_id = key;
    let request = Request::Chat {
        message_id: message_id.clone(),
        text: task,
    };
    let started = Instant::now();
    let done = Box::pin(finish(daemon, uid, request, args.timeout, &mut alarm)).await;
    if done.outcome.is_err() {
        // The call that the cut caught dies at the cut, not at its limit.
        stop::kill_children(&inherited);
    }
    let ending = Ending::of(done.outcome.as_ref(), done.stop, done.call.as_deref())
        .advise(place.made.is_none());
    #[cfg(feature = "trajectory")]
    if let Some(path) = args.trajectory {
        if ran_no_op(done.outcome.as_ref()) {
            eprintln!(
                "lg run: no trajectory in {}: the task ran no op of its own",
                path.display()
            );
        } else {
            let info = crate::atif::Info {
                model_name: Some(model_label(&serve)),
                reasoning_effort: serve.reasoning.and_then(|effort| {
                    clap::ValueEnum::to_possible_value(&effort)
                        .map(|value| value.get_name().to_owned())
                }),
                // The session takes the id that the owner names, not the key.
                session_id: Some(args.message_id.unwrap_or_else(|| message_id.clone())),
                extra: Some(serde_json::json!({"command": "lg run"})),
                ..crate::atif::Info::littleguy()
            };
            let op = crate::atif::Op::Message(message_id);
            write_trajectory(path, place.db.clone(), agent, op, info).await;
        }
    }
    #[cfg(not(feature = "trajectory"))]
    let _ = (agent, message_id);
    // An MCP server, or a call that the cut op started since, goes now.
    stop::kill_children(&inherited);
    let written = report(
        &ending,
        done.state.as_ref(),
        started.elapsed(),
        &mut std::io::stdout().lock(),
    );
    // The temp folder goes last, after the trajectory read it.
    drop(place);
    if let Err(cut) = done.outcome {
        stop::leave(cut.status(), telemetry);
    }
    // A drop at the return would wait for each export with no bound, and
    // the listener would swallow each signal meanwhile.
    stop::send_telemetry(telemetry, &mut alarm).await;
    Ok(ending.failure.is_none() && written)
}

/// The text of the `--overlay` file, if `args` names one.
///
/// # Errors
///
/// Returns an error when the file does not read.
#[cfg(feature = "prompt-optimizer")]
fn overlay_text(args: &RunArgs) -> Result<Option<String>> {
    args.overlay
        .as_ref()
        .map(|path| {
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
        })
        .transpose()
}

/// A build without the prompt optimizer takes no `--overlay`.
#[cfg(not(feature = "prompt-optimizer"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with the optimizer reads a file, which can fail"
)]
const fn overlay_text(_args: &RunArgs) -> Result<Option<String>> {
    Ok(None)
}

/// Sets the parts of `config` that the flags of `args` win over.
fn apply_flags(config: &mut Config, args: &RunArgs) {
    if let Some(dir) = args.skills_dir.clone() {
        config.skills.dir = Some(dir);
    }
    // A trial of the metaskill writes its task skills, whatever the mode
    // of the agent (ADR `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    if args.task_skill {
        config.skills.mode = littleguy_core::config::SkillMode::Metaskill;
    } else if args.shelf {
        config.skills.mode = littleguy_core::config::SkillMode::Shelf;
    }
    if let Some(steps) = args.max_steps {
        config.max_steps = Some(steps);
    }
}

/// The trial mode of `args`, whose MCP calls carry `mcp_meta`.
const fn trial_of(args: &RunArgs, mcp_meta: McpMeta) -> Trial {
    Trial {
        held: args.trial,
        #[cfg(feature = "skills")]
        task_skill: args.task_skill,
        #[cfg(not(feature = "skills"))]
        task_skill: false,
        mcp_meta,
        editor_access: daemon::EditorAccess::Closed,
    }
}

/// How a task runs as an eval trial.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Trial {
    /// Every run may only read (ADR `a-skill-proves-its-gain`).
    pub held: bool,
    /// Each op gets a task skill from the metaskill of the skills folder,
    /// with no gate to ask (ADR `a-metaskill-writes-the-skill`).
    pub task_skill: bool,
    /// The `_meta` fields of each MCP call (ADR
    /// `lessons-prove-their-gain`).
    pub mcp_meta: McpMeta,
    /// Whether an editor can connect. The assistant of an editor opens
    /// through [`open`] too, and keeps the editor tools.
    pub editor_access: daemon::EditorAccess,
}

/// Opens the daemon of a task on `db`, as `lg serve` opens it, with each op
/// finished before its answer. The folders in the config `folder` work as
/// under `lg serve`, but nothing watches or reloads a config file. Then the
/// daemon readies itself for the op, as the first tick of `lg serve` does.
///
/// # Errors
///
/// Returns an error when another daemon holds `db`, a key is missing, or a
/// part of the daemon does not open.
pub async fn open(
    config: &Config,
    folder: Option<&Path>,
    serve: &ServeArgs,
    db: &Path,
    uid: u32,
    trial: Trial,
    overlay: Option<&str>,
) -> Result<daemon::Daemon> {
    crate::check_free(db)?;
    let keys = Arc::new(house_keys::HouseKeys::open(db, &house_keys::process_env())?);
    let model = crate::build_model(serve, db, |var| keys.get(var))?;
    #[cfg_attr(
        not(any(feature = "skills", feature = "acp")),
        expect(unused_mut, reason = "only skills and acp set a field")
    )]
    let mut extras = crate::shared_extras(config, serve, db, &keys, None, &trial.mcp_meta).await?;
    #[cfg(feature = "skills")]
    {
        extras.task_always = trial.task_skill;
    }
    #[cfg(feature = "acp")]
    {
        extras.editor_access = trial.editor_access;
    }
    let daemon = daemon::Daemon::open_with(db, config, model, uid, false, extras)?.finishing_ops();
    let mut daemon = match folder {
        Some(folder) => crate::with_config_folder(daemon, folder),
        None => daemon,
    };
    // A trial changes nothing outside its temp folder: each call that does
    // more than read is denied, and the model reads the denial.
    if trial.held {
        daemon.hold_every_run();
    }
    daemon.ready_one_shot().await?;
    // The overlay goes in after the skills sync, so it keeps the skills
    // of the folder.
    #[cfg(feature = "prompt-optimizer")]
    if let Some(text) = overlay {
        let overlay = serde_json::from_str(text)
            .map_err(|error| anyhow::anyhow!("the --overlay file is not overlay JSON: {error}"))?;
        daemon.trial_refine()?.use_overlay(overlay).await?;
    }
    #[cfg(not(feature = "prompt-optimizer"))]
    let _ = overlay;
    Ok(daemon)
}

/// [`open`], then the memory catches up (issue #507). The fresh assistant
/// of an editor calls [`open`] alone: its loop runs the upkeep itself.
///
/// # Errors
///
/// As [`open`].
async fn open_caught_up(
    config: &Config,
    folder: Option<&Path>,
    serve: &ServeArgs,
    db: &Path,
    uid: u32,
    trial: Trial,
    overlay: Option<&str>,
) -> Result<daemon::Daemon> {
    #[cfg_attr(
        not(feature = "aletheia"),
        expect(unused_mut, reason = "only a memory in AletheiaDB catches up")
    )]
    let mut daemon = open(config, folder, serve, db, uid, trial, overlay).await?;
    #[cfg(feature = "aletheia")]
    daemon.catch_up_memory().await;
    Ok(daemon)
}

/// Why a task stopped before its op ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// The op ran past `--timeout`, this many seconds.
    Timeout(u64),
    /// A signal stopped the task.
    Signal(stop::Signal),
}

impl Cut {
    /// The exit status of the cut task.
    const fn status(self) -> i32 {
        match self {
            Self::Timeout(_) => 1,
            Self::Signal(signal) => signal.status(),
        }
    }
}

/// What one op left: its answer, the state of the assistant after it, and
/// the call that waits for an approval.
struct Done {
    /// The answer, or why the task stopped before it. A cut op still runs.
    outcome: Result<Response, Cut>,
    /// The state of the assistant after the op, when it is known.
    state: Option<AgentState>,
    /// How this op stopped, when it ended without a failure.
    stop: Option<AgentStop>,
    /// The call that waits, in words.
    call: Option<String>,
}

/// Runs `request` on `daemon` to its end, or until `timeout` seconds pass
/// or `alarm` rings, then closes the daemon.
///
/// The engine runs each model and tool call with `block_in_place`, so a
/// drive holds its thread until the call returns. A timer around the drive
/// on the same task never fires in that time. So the op runs on a task of
/// its own, and this task waits for it, the cap or a signal.
async fn finish(
    mut daemon: daemon::Daemon,
    uid: u32,
    request: Request,
    timeout: Option<u64>,
    alarm: &mut stop::Alarm,
) -> Done {
    let op = tokio::spawn(async move {
        let before = daemon.state().await;
        let response = daemon.handle_request(uid, request).await;
        (daemon, before, response)
    });
    let cap = async {
        match timeout {
            Some(secs) => tokio::time::sleep(Duration::from_secs(secs)).await,
            None => std::future::pending().await,
        }
    };
    let cut = |cut: Cut| Done {
        outcome: Err(cut),
        state: None,
        stop: None,
        call: None,
    };
    let joined = tokio::select! {
        joined = op => joined,
        () = cap => return cut(Cut::Timeout(timeout.unwrap_or_default())),
        signal = alarm.next() => return cut(Cut::Signal(signal)),
    };
    let (mut daemon, before, response) = match joined {
        Ok(joined) => joined,
        Err(error) => {
            return Done {
                outcome: Ok(Response::Error {
                    message: format!("the op stopped: {error}"),
                }),
                state: None,
                stop: None,
                call: None,
            };
        }
    };
    let stop = daemon.op_stop();
    let state = daemon
        .state()
        .await
        .inspect_err(|error| {
            tracing::warn!(error = %format!("{error:#}"), "the state of the assistant is not known");
        })
        .ok()
        .flatten();
    // An op that a bound ended can leave text beside its tool calls. With
    // no state from before the op, nobody can tell whose text it is.
    let part = match (&response, &before, &state) {
        (Response::NoAnswer { .. }, Ok(before), Some(after)) => {
            daemon::part_of_answer(before.as_ref(), after)
        }
        _ => None,
    };
    let response = part.unwrap_or(response);
    let call = match &response {
        Response::Waiting { approval, .. } | Response::Busy { approval, .. } => {
            waiting_call(&mut daemon, uid, *approval).await
        }
        _ => None,
    };
    // The runtime and its lock go now. Nothing else of the daemon runs.
    drop(daemon);
    Done {
        outcome: Ok(response),
        state,
        stop,
        call,
    }
}

/// Writes the answer to `out`, and why the task failed and one line on the
/// op to stderr. Returns whether the answer was written: an answer that
/// cannot reach stdout, such as on a full disk, fails the task.
fn report(
    ending: &Ending,
    state: Option<&AgentState>,
    took: Duration,
    out: &mut impl std::io::Write,
) -> bool {
    let written = ending.answer.as_ref().is_none_or(|text| {
        writeln!(out, "{text}")
            .and_then(|()| out.flush())
            .inspect_err(|error| eprintln!("lg run: the answer was not written to stdout: {error}"))
            .is_ok()
    });
    if let Some(failure) = &ending.failure {
        eprintln!("lg run: {failure}");
    }
    let spent = state.map_or_else(String::new, |state| {
        format!(", {} rounds, {} tokens", state.rounds, state.tokens_used)
    });
    eprintln!(
        "lg run: {}{spent}, {:.1} s",
        ending.stop,
        took.as_secs_f64()
    );
    written
}

/// The text of the task: `task`, or all of `stdin` when `task` is `-`.
fn task_text(task: &str, mut stdin: impl Read) -> Result<String> {
    let text = if task == "-" {
        let mut text = String::new();
        stdin
            .read_to_string(&mut text)
            .context("reading the task from stdin")?;
        text
    } else {
        task.to_owned()
    };
    let text = text.trim();
    if text.is_empty() {
        bail!("the task is empty");
    }
    Ok(text.to_owned())
}

/// The config of a task, read as [`read_config`] reads it, with its
/// folders expanded (ADR `folders-the-config-names`). `folder_flag` is
/// `--config-folder`. It replaces the folder of the file, because an eval
/// trial runs on a copy of the config. The folder becomes absolute.
///
/// # Errors
///
/// Returns an error when the config is not valid or a folder path is not
/// valid.
pub fn run_config(
    explicit: Option<&Path>,
    folder_flag: Option<&Path>,
    env: &Env,
) -> Result<RunConfig> {
    let RunConfig { mut config, folder } = read_config(explicit, env)?;
    let folder = folder_flag
        .map(Path::to_path_buf)
        .or(folder)
        .map(|folder| crate::paths::absolute_folder(&folder));
    config.expand_folders(folder.as_deref(), env.home.as_deref())?;
    Ok(RunConfig { config, folder })
}

/// The config of a task. It reads as `lg serve` does: `--config`, the text
/// of `LG_CONFIG_TOML`, or the default file. The text of `LG_CONFIG_TOML`
/// is parsed in memory: `lg serve` writes it beside its database, where a
/// running daemon reloads it, and a task must not change that file. When
/// the config names no owner, the owner is `$USER`, else [`DEFAULT_OWNER`].
/// With no config, each other key takes its default too. With no `HOME`,
/// there is no default file to read.
///
/// The folder of the config is the one that `lg serve` uses: the folder of
/// the file, of the default file even before it exists, or the data folder
/// for the text of `LG_CONFIG_TOML`. With no `HOME`, the defaults and the
/// text have no folder.
///
/// # Errors
///
/// Returns an error when the config does not read, or both `--config` and
/// the text of `LG_CONFIG_TOML` are set.
fn read_config(explicit: Option<&Path>, env: &Env) -> Result<RunConfig> {
    let owner = Some(
        env.user
            .as_deref()
            .filter(|user| !user.trim().is_empty())
            .unwrap_or(DEFAULT_OWNER),
    );
    if let Some(config) = env.text_config(explicit, owner)? {
        return Ok(RunConfig {
            config,
            folder: env.data().ok(),
        });
    }
    if let Some(path) = explicit {
        return Ok(RunConfig {
            config: Config::load_with_owner(path, owner)?,
            folder: path.parent().map(Path::to_path_buf),
        });
    }
    let default = env.config().ok();
    let folder = default
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    if let Some(path) = default
        && path.exists()
    {
        return Ok(RunConfig {
            config: Config::load_with_owner(&path, owner)?,
            folder,
        });
    }
    Ok(RunConfig {
        config: Config::parse_with_owner("", owner)?,
        folder,
    })
}

/// The config of a task, and the folder of its skills, its scripts and
/// its projects.
#[derive(Debug)]
pub struct RunConfig {
    /// The config.
    pub config: Config,
    /// The folder of the config file, or the data folder for the text of
    /// `LG_CONFIG_TOML`. `None` with no `HOME`: then the skills and the
    /// scripts take no default folder, and a relative `[projects] dir`
    /// starts at the working folder.
    pub folder: Option<PathBuf>,
}

/// The sections of `config` whose service `lg run` never starts. Each one
/// would be ignored quietly, so the task refuses it.
fn unstarted(config: &Config) -> Vec<&'static str> {
    [
        (config.durability.is_some(), "[durability]"),
        (config.hooks.is_some(), "[hooks]"),
        (config.chat_relay.is_some(), "[chat_relay]"),
        (!config.camel.is_empty(), "[[camel.route]]"),
        (config.jobs.is_some(), "[jobs]"),
        (config.san_mateo.is_some(), "[san_mateo]"),
        (config.council.is_some(), "[council]"),
    ]
    .into_iter()
    .filter_map(|(set, section)| set.then_some(section))
    .collect()
}

/// Drops each section of `config` that `lg run` does not start. An eval
/// trial runs the config of an agent that serves, which may have them.
fn drop_unstarted(config: &mut Config) {
    config.durability = None;
    config.hooks = None;
    config.chat_relay = None;
    config.camel.clear();
    config.jobs = None;
    // The Google and API tools need San Mateo.
    config.san_mateo = None;
    config.google = None;
    config.api = None;
    config.council = None;
}

/// Fails when `config` has a section that `lg run` does not start.
///
/// # Errors
///
/// Returns an error that names each such section.
pub fn refuse_unstarted(config: &Config) -> Result<()> {
    let sections = unstarted(config);
    if sections.is_empty() {
        return Ok(());
    }
    bail!(
        "lg run does not start {}: take {} out of the config, or run it under `lg serve`",
        sections.join(", "),
        if sections.len() == 1 { "it" } else { "them" }
    )
}

/// The model of `args` as `<provider>:<model>`, for the trajectory.
#[cfg(feature = "trajectory")]
fn model_label(args: &ServeArgs) -> String {
    use crate::ModelChoice;
    let (provider, default) = match args.model {
        ModelChoice::Offline => ("offline", littleguy_models::offline::OFFLINE_MODEL_ID),
        ModelChoice::Claude => ("anthropic", CLAUDE_DEFAULT),
        ModelChoice::OpenAi => ("openai", ""),
        ModelChoice::ChatgptPlan => ("chatgpt-plan", ""),
        ModelChoice::OpenRouter => ("openrouter", ""),
    };
    format!(
        "{provider}:{}",
        args.model_name.as_deref().unwrap_or(default)
    )
}

/// The Claude model when `--model-name` names none.
#[cfg(all(feature = "trajectory", feature = "claude"))]
const CLAUDE_DEFAULT: &str = littleguy_models::claude::DEFAULT_MODEL;

/// A build without Claude refuses `--model claude` before a task runs.
#[cfg(all(feature = "trajectory", not(feature = "claude")))]
const CLAUDE_DEFAULT: &str = "";

/// Whether the op of a task that ended with `outcome` never ran: the
/// daemon answered before it sent the op. A call that waits from an
/// earlier op, a message id that ran before and a dropped message open no
/// run, so the last op of the assistant is an op of another task.
#[cfg(feature = "trajectory")]
const fn ran_no_op(outcome: Result<&Response, &Cut>) -> bool {
    matches!(
        outcome,
        Ok(Response::Busy { .. } | Response::Duplicate { .. } | Response::Dropped)
    )
}

/// Writes the trajectory of `op` of `agent` in `db` to `path`, on a
/// blocking thread. `op` is the op of the message of the task, so the file
/// never holds the op of another task. A failure writes no file and says
/// why on stderr: the task ended as it ended.
#[cfg(feature = "trajectory")]
async fn write_trajectory(
    path: PathBuf,
    db: PathBuf,
    agent: String,
    op: crate::atif::Op,
    info: crate::atif::Info,
) {
    let shown = path.display().to_string();
    let written = tokio::task::spawn_blocking(move || {
        let trajectory = crate::atif::export(&db, &agent, op, &info)?;
        crate::atif::write(&path, &trajectory)
    })
    .await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("lg run: no trajectory in {shown}: {error:#}"),
        Err(error) => eprintln!("lg run: no trajectory in {shown}: the export stopped: {error}"),
    }
}

/// The call that waits as request `approval`, in words.
async fn waiting_call(daemon: &mut daemon::Daemon, uid: u32, approval: i64) -> Option<String> {
    match daemon.handle_request(uid, Request::Approvals).await {
        Response::Approvals { entries } => entries
            .into_iter()
            .find(|entry| entry.id == approval)
            .map(|entry| format!("`{}` ({})", entry.tool, entry.text)),
        _ => None,
    }
}

/// How a task ended: what goes to stdout, why it failed, and its stop.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ending {
    /// The answer, for stdout.
    answer: Option<String>,
    /// Why the task failed. `None` is success.
    failure: Option<String>,
    /// How the op stopped, in a word or two.
    stop: String,
}

impl Ending {
    /// The ending of a task that answered `response`, or that `response`
    /// says was cut. `stop` is how this op stopped, never how an earlier op
    /// of the same database did. `call` names a call that waits for an
    /// approval.
    fn of(response: Result<&Response, &Cut>, stop: Option<AgentStop>, call: Option<&str>) -> Self {
        let failed = |failure: String, word: &str| Self {
            answer: None,
            failure: Some(failure),
            stop: stop
                .filter(|stop| *stop != AgentStop::Completed)
                .map_or_else(|| word.to_owned(), stop_name),
        };
        let waits = |approval: i64, connect: Option<&ConnectNeed>, what: &str| {
            let call = call.unwrap_or("a call");
            if let Some(need) = connect {
                return format!(
                    "{call} waits for an account as request #{approval}, and lg run cannot \
                     connect it. Run `{}` while `lg serve` runs, then run the task again",
                    need.command()
                );
            }
            format!(
                "{call} {what} as request #{approval}, and lg run cannot approve it. \
                 Set the approve mode of [sandbox] so that no call waits"
            )
        };
        let response = match response {
            Ok(response) => response,
            Err(Cut::Timeout(secs)) => {
                return Self {
                    answer: None,
                    failure: Some(format!("the task ran past --timeout {secs}s and stopped")),
                    stop: String::from("timed out"),
                };
            }
            Err(Cut::Signal(signal)) => {
                return Self {
                    answer: None,
                    failure: Some(format!("the signal {} stopped the task", signal.name())),
                    stop: format!("stopped by {}", signal.name()),
                };
            }
        };
        match response {
            Response::Reply { text, .. } => match stop {
                None | Some(AgentStop::Completed) => Self {
                    answer: Some(text.clone()),
                    failure: None,
                    stop: String::from("completed"),
                },
                Some(early) => Self {
                    answer: Some(text.clone()),
                    failure: Some(format!(
                        "the op stopped early ({}) with part of an answer",
                        stop_name(early)
                    )),
                    stop: stop_name(early),
                },
            },
            Response::Waiting { approval, connect } => failed(
                waits(*approval, connect.as_ref(), "waits for an approval"),
                "waiting",
            ),
            Response::Busy { approval, connect } => failed(
                waits(
                    *approval,
                    connect.as_ref(),
                    "from an earlier op waits for an approval",
                ),
                "busy",
            ),
            Response::NoAnswer { reason } => failed(format!("no answer: {reason}"), "failed"),
            Response::Error { message } => failed(format!("error: {message}"), "failed"),
            Response::Dropped => failed(String::from("the daemon dropped the task"), "dropped"),
            Response::Duplicate { .. } => failed(
                String::from("this --message-id ran before on this database, so nothing ran again"),
                "duplicate",
            ),
            other => failed(format!("an unexpected answer: {other:?}"), "failed"),
        }
    }

    /// This ending with a hint for the caller of `lg run` in place of
    /// [`daemon::GO_ON`], the hint for a person in a chat. With `kept`, the
    /// database stays, so a new task can go on from this one. A fresh
    /// database goes at the end, and nothing can.
    fn advise(mut self, kept: bool) -> Self {
        let mut out_of_rounds = false;
        // The hint ends the note that the daemon puts under a partial
        // answer. The same words of the model stay.
        let tail = format!("{}.)", daemon::GO_ON);
        if let Some(answer) = &mut self.answer
            && let Some(rest) = answer.strip_suffix(&tail)
        {
            *answer = format!("{rest}.)");
            out_of_rounds = true;
        }
        if let Some(failure) = &mut self.failure {
            if let Some(rest) = failure.strip_suffix(daemon::GO_ON) {
                *failure = rest.to_owned();
                out_of_rounds = true;
            }
            if out_of_rounds {
                failure.push_str(". Raise --max-steps to give the task more");
                if kept {
                    failure.push_str(", or run a new task on the same --db to go on");
                }
            }
        }
        self
    }
}

/// The name of `stop`, as the engine writes it, such as `steps_exhausted`.
fn stop_name(stop: AgentStop) -> String {
    serde_json::to_value(stop)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{stop:?}"))
}

/// Where the database of a task lives: the `--db` of the caller, which
/// stays, or a fresh private folder in the temp folder, which goes when
/// the task ends, also when it fails.
struct Place {
    /// The database.
    db: PathBuf,
    /// The folder to remove at the end, when the task made it.
    made: Option<PathBuf>,
}

impl Place {
    /// The place of `db`, or a fresh folder when it is `None`.
    fn new(db: Option<PathBuf>) -> Result<Self> {
        if let Some(db) = db {
            return Ok(Self { db, made: None });
        }
        let dir = fresh_dir(&std::env::temp_dir())?;
        Ok(Self {
            db: dir.join("lg.db"),
            made: Some(dir),
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Some(dir) = &self.made
            && let Err(error) = std::fs::remove_dir_all(dir)
        {
            tracing::warn!(dir = %dir.display(), %error, "the temp folder of the task stays");
        }
    }
}

/// Makes a new folder in `base` that only this user can open, named for
/// this process, the clock and a count. It never takes a folder that
/// exists. The count keeps two folders of one clock tick apart.
///
/// # Errors
///
/// Returns an error when the folder cannot be made.
pub fn fresh_dir(base: &Path) -> Result<PathBuf> {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = base.join(format!("lg-run-{}-{nanos}-{made}", std::process::id()));
    crate::system::private_dir()
        .create(&dir)
        .with_context(|| format!("making {}", dir.display()))?;
    Ok(dir)
}

mod stop;
#[cfg(test)]
mod tests;
