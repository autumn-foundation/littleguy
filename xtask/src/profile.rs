//! `cargo xtask profile`: the valgrind harness (ADR
//! `profile-under-valgrind`).
//!
//! Two runs share it. `bench` runs the gungraun benches of the workspace
//! under callgrind, and adds DHAT or memcheck on request. Their counts are
//! exact, so a baseline comparison finds a regression of one percent.
//! `daemon` runs a real `lg serve` under one valgrind tool, sends it
//! messages through `lg chat`, stops it, and writes the profile and a
//! summary to `target/profile/`.

use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use smop::prelude::*;

pub mod answers;
mod pages;
pub mod pushes;
mod recalls;
mod replica;
mod rounds;
mod threads;

/// A valgrind tool that the harness can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Tool {
    /// Instruction counts and the call graph.
    Callgrind,
    /// Heap allocations: how many, how large, how long they live.
    Dhat,
    /// Invalid reads and writes, and leaks. It matters for the C code under
    /// the workspace: SQLite and the TLS provider.
    Memcheck,
}

impl Tool {
    /// The name that valgrind and gungraun take.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Callgrind => "callgrind",
            Self::Dhat => "dhat",
            Self::Memcheck => "memcheck",
        }
    }
}

/// Arguments of `cargo xtask profile bench`.
#[derive(Debug, Args)]
pub struct BenchArgs {
    /// Run this tool too. Callgrind always runs. Repeat it for more.
    #[arg(long = "tool", value_enum)]
    pub tools: Vec<Tool>,
    /// Save the counts as the baseline of this name.
    #[arg(long)]
    pub save_baseline: Option<String>,
    /// Compare the counts with the baseline of this name.
    #[arg(long)]
    pub baseline: Option<String>,
    /// Fail when the instructions of a bench grow by more than this many
    /// percent. It needs a baseline to compare with.
    #[arg(long)]
    pub fail_over: Option<f64>,
    /// Run only the benches whose path matches this pattern, such as
    /// `pages::to_text`.
    pub filter: Option<String>,
}

/// Arguments of `cargo xtask profile daemon`.
#[derive(Debug, Args)]
pub struct DaemonArgs {
    /// The valgrind tool that runs `lg serve`.
    #[arg(long, value_enum, default_value = "callgrind")]
    pub tool: Tool,
    /// How many messages `lg chat` sends before the daemon stops.
    #[arg(long, default_value_t = 5)]
    pub messages: u32,
    /// How many seconds the daemon idles after the messages. An always-on
    /// daemon spends its life in the one-second tick, so this phase
    /// measures the tick. The summary prints the cost of one tick.
    #[arg(long, default_value_t = 0)]
    pub idle: u64,
    /// How many times the owner reads the history, the rhythm, the diary
    /// and the spend after the messages. Each read goes through `lg` and
    /// the view of the daemon, as a page does. The summary prints the cost
    /// of one read.
    #[arg(long, default_value_t = 0)]
    pub reads: u32,
    /// How many times the owner searches the memory after the messages,
    /// through `lg recall`. The `recall` tool of the assistant takes the same
    /// path. The messages then spread over topics, and the agent has 30
    /// skills. With callgrind the profile holds only the searches, and the
    /// summary prints the cost of one.
    #[arg(long, default_value_t = 0, conflicts_with_all = ["answer", "idle", "pages", "pushes", "reads", "restart", "thread"])]
    pub recalls: u32,
    /// How many skills the agent keeps, each a `SKILL.md` of about 3 KB in
    /// the skills folder. The idle tick looks at each one. With `--recalls`
    /// the agent has 30 unless this says another number.
    #[arg(long, default_value_t = 0)]
    pub skills: u32,
    /// How many times a browser tab of the owner opens the chat and polls
    /// after the messages. An open tab polls once a minute, so these
    /// requests repeat all day. The summary prints the cost of one page
    /// and of one poll.
    #[arg(long, default_value_t = 0)]
    pub pages: u32,
    /// How many messages a side thread takes after the messages of the main
    /// chat. The summary prints the cost of one, and of the open and the
    /// close of the thread around it.
    #[arg(long, default_value_t = 0)]
    pub thread: u32,
    /// Stream each answer in this many pieces, from a model server on a
    /// loopback port. The offline model answers in one piece, and a real
    /// model sends one piece for each token or few. The summary prints the
    /// cost of the read of one piece.
    #[arg(long, default_value_t = 0)]
    pub answer: u32,
    /// The API of the server of `--answer`.
    #[arg(long, value_enum, default_value = "claude")]
    pub wire: answers::Wire,
    /// Profile a restart. A daemon with no valgrind takes the messages and
    /// stops. Then the tool runs the next start of that daemon, until its
    /// socket opens. The summary prints the cost of the start and of the
    /// fills of the vector index of the memory.
    #[arg(long)]
    pub restart: bool,
    /// Give the owner a replica in a folder, as each agent of zerg has one.
    /// `lg` then ships its files while it runs, also while it idles. The
    /// build adds the `durability` feature. The summary prints the cost of
    /// one ship of the memory. A ship comes every 30 seconds, so add
    /// `--idle`.
    #[arg(long)]
    pub durable: bool,
    /// How many times the agent edits a checkout of a project and pushes its
    /// branch, instead of the messages of `--messages`. The project is the
    /// source of `littleguy-core`, behind a git proxy on a loopback port,
    /// and a model server calls the tools. The build adds the `projects`
    /// feature. The summary prints the cost of one push and of its scan for
    /// the house keys.
    #[arg(long, default_value_t = 0, conflicts_with_all = ["answer", "restart", "thread"])]
    pub pushes: u32,
    /// How many files of the project of `--pushes` the agent reads in one
    /// message, one in each tool round, instead of the messages of
    /// `--messages`. An agent that codes runs hundreds of rounds in one
    /// message, and each round asks the model with all of them. The summary
    /// prints the cost of one round.
    #[arg(long, default_value_t = 0, conflicts_with_all = ["answer", "pushes", "recalls", "restart", "thread"])]
    pub rounds: u32,
    /// How many seconds the daemon may take to open its socket. Valgrind
    /// runs code ten to fifty times slower.
    #[arg(long, default_value_t = 300)]
    pub start_secs: u64,
}

/// The version of a package in `Cargo.lock`.
fn locked_version(lock: &str, package: &str) -> Option<String> {
    let needle = format!("name = \"{package}\"\nversion = \"");
    let start = lock.find(&needle)? + needle.len();
    let end = lock[start..].find('"')?;
    Some(lock[start..start + end].to_owned())
}

/// Fails unless valgrind and the gungraun runner of the locked version are
/// on the path. The runner and the library must match exactly.
fn check_tools(root: &Path) -> Result<()> {
    path::which("valgrind").context("install valgrind, such as `apt install valgrind`")?;
    let lock = fs::read_string(root.join("Cargo.lock"))?;
    let version = locked_version(&lock, "gungraun").context("gungraun is not in Cargo.lock")?;
    let hint = format!("cargo install gungraun-runner --version {version} --locked");
    path::which("gungraun-runner").with_context(|| format!("install the runner: `{hint}`"))?;
    let found = sh::cmd("gungraun-runner").arg("--version").output()?;
    if !found.contains(&version) {
        bail!(
            "gungraun-runner is `{}`, the lock needs {version}: `{hint}`",
            found.trim()
        );
    }
    Ok(())
}

/// The environment of the bench run: the extra tools, the baselines and
/// the regression limit, as the gungraun runner reads them.
pub fn bench_env(args: &BenchArgs) -> Result<Vec<(&'static str, String)>> {
    let mut env = Vec::new();
    let extra: Vec<&str> = args
        .tools
        .iter()
        .filter(|tool| **tool != Tool::Callgrind)
        .map(|tool| tool.name())
        .collect();
    if !extra.is_empty() {
        env.push(("GUNGRAUN_TOOLS", extra.join(",")));
    }
    if let Some(name) = &args.save_baseline {
        env.push(("GUNGRAUN_SAVE_BASELINE", name.clone()));
    }
    if let Some(name) = &args.baseline {
        env.push(("GUNGRAUN_BASELINE", name.clone()));
    }
    if let Some(percent) = args.fail_over {
        if args.baseline.is_none() && args.save_baseline.is_none() {
            bail!("--fail-over compares with a baseline: add --baseline <name>");
        }
        env.push(("GUNGRAUN_CALLGRIND_LIMITS", format!("ir={percent}%")));
    }
    Ok(env)
}

/// Runs the gungraun benches of every crate.
pub fn bench(root: &Path, args: &BenchArgs) -> Result<()> {
    check_tools(root)?;
    let mut command = sh::cargo()
        .args(["bench", "--workspace", "--exclude", crate::BRAIN])
        .args(["--bench", "*", "--locked"])
        .dir(root)
        .echo();
    if let Some(filter) = &args.filter {
        command = command.args(["--", filter.as_str()]);
    }
    for (key, value) in bench_env(args)? {
        command = command.env(key, value);
    }
    command.run()?;
    println!("profiles: {}", root.join("target/gungraun").display());
    Ok(())
}

/// The directory of the daemon profiles.
pub fn out_dir(root: &Path) -> PathBuf {
    root.join("target").join("profile")
}

/// The valgrind arguments of `tool`, writing its output under `out`.
pub fn valgrind_args(tool: Tool, out: &Path) -> Vec<String> {
    let file = out.join(format!("daemon.{}", tool.name()));
    let file = file.display();
    let mut args = vec![format!("--tool={}", tool.name())];
    match tool {
        Tool::Callgrind => {
            args.push(format!("--callgrind-out-file={file}.out"));
            // Each thread of the runtime adds its own costs to one file.
            args.push("--separate-threads=no".to_owned());
        }
        Tool::Dhat => args.push(format!("--dhat-out-file={file}.json")),
        Tool::Memcheck => {
            args.push(format!("--log-file={file}.log"));
            args.push("--leak-check=full".to_owned());
            args.push("--show-leak-kinds=definite".to_owned());
            args.push("--errors-for-leak-kinds=definite".to_owned());
        }
    }
    args
}

/// The config of the profiled daemon. Its owner is fixed, its web pages
/// take any free port, and it reaches no network: the model is offline and
/// the hashing embedder runs.
pub const DAEMON_CONFIG: &str = "owner = \"profile\"\n\n\
     [memory]\nenabled = true\n\n\
     [tools]\nweb_fetch = false\nweb_search = false\n\n\
     [ui]\nbind = \"127.0.0.1:0\"\n";

/// The cargo feature of `lg` that swaps its allocator for mimalloc (ADR
/// `lg-allocates-with-mimalloc`).
pub const ALLOCATOR_FEATURE: &str = "mimalloc";

/// The feature arguments of a build of `lg` for `tool`, from the default
/// features of the crate. DHAT and memcheck replace the allocator of the C
/// library, so they see no call of mimalloc. Their build keeps each default
/// feature but the allocator. Callgrind counts any allocator, so its build
/// is the build that an owner runs. Each build adds the features of `more`.
pub fn feature_args(tool: Tool, defaults: &[String], more: &[&str]) -> Vec<String> {
    match tool {
        Tool::Callgrind if more.is_empty() => Vec::new(),
        Tool::Callgrind => vec![String::from("--features"), more.join(",")],
        Tool::Dhat | Tool::Memcheck => {
            let kept: Vec<&str> = defaults
                .iter()
                .map(String::as_str)
                .filter(|feature| *feature != ALLOCATOR_FEATURE)
                .chain(more.iter().copied())
                .collect();
            vec![
                String::from("--no-default-features"),
                String::from("--features"),
                kept.join(","),
            ]
        }
    }
}

/// The default features of the `littleguy` crate.
fn lg_defaults(root: &Path) -> Result<Vec<String>> {
    crate::features::workspace(root)?
        .into_iter()
        .find(|krate| krate.name == "littleguy")
        .and_then(|krate| krate.features.get("default").cloned())
        .context("the littleguy crate has no default features")
}

/// Builds `lg` in the `profiling` profile for `tool` and returns its path.
pub fn build_lg(root: &Path, tool: Tool) -> Result<PathBuf> {
    build_lg_with(root, tool, &[])
}

/// As [`build_lg`], with the features of `more` too.
fn build_lg_with(root: &Path, tool: Tool, more: &[&str]) -> Result<PathBuf> {
    let features = feature_args(tool, &lg_defaults(root)?, more);
    sh::cargo()
        .args([
            "build",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy",
            "--bin",
            "lg",
        ])
        .args(features)
        .dir(root)
        .echo()
        .run()?;
    Ok(root.join("target").join("profiling").join("lg"))
}

/// A daemon, under valgrind or not. Drop stops it, so a failed run leaves no
/// process behind.
pub struct Daemon {
    child: Child,
}

impl Daemon {
    /// Starts `process` as the daemon.
    pub fn spawn(process: &mut Process) -> Result<Self> {
        Ok(Self {
            child: process.spawn().context("starting the daemon")?,
        })
    }

    /// Stops the daemon with SIGTERM. Valgrind writes its output when the
    /// program ends on a signal, so the profile holds the whole run.
    pub fn stop(mut self) -> Result<()> {
        sh::cmd("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .run()?;
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            if self.child.try_wait()?.is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        bail!("the daemon did not stop within 120 seconds")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // The process can be gone already, and a drop cannot fail.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The search path of the shell, the one variable that the profiled
/// processes keep.
pub fn path_env() -> Vec<(&'static str, String)> {
    std::env::var("PATH")
        .map(|path| vec![("PATH", path)])
        .unwrap_or_default()
}

/// Waits until `socket` exists, or fails when the daemon exits first.
pub fn wait_for(socket: &Path, daemon: &mut Daemon, limit: Duration) -> Result<()> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if socket.exists() {
            return Ok(());
        }
        if let Some(status) = daemon.child.try_wait()? {
            bail!("the daemon exited before it opened its socket: {status}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    bail!(
        "the daemon opened no socket within {} seconds",
        limit.as_secs()
    )
}

/// Runs the client `lg` with `args` against the daemon at `socket`. It
/// returns what the client printed, or fails with what it said.
fn ask(lg: &Path, home: &Path, socket: &Path, args: &[&str]) -> Result<String> {
    // A clean environment here too: `LG_SOCKET` would send the request to
    // another socket.
    let sent = Process::new(lg)
        .arg("--socket")
        .arg(socket)
        .args(args)
        .env_clear()
        .envs(path_env())
        .env("HOME", home)
        .output()
        .with_context(|| format!("lg {args:?}"))?;
    if !sent.status.success() {
        bail!(
            "lg {args:?} failed: {}",
            String::from_utf8_lossy(&sent.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&sent.stdout).into_owned())
}

/// The features that the phases of `args` need past the default ones.
fn extra_features(args: &DaemonArgs) -> Vec<&'static str> {
    [
        (args.durable, replica::FEATURE),
        (args.pushes + args.rounds > 0, pushes::FEATURE),
    ]
    .into_iter()
    .filter_map(|(on, feature)| on.then_some(feature))
    .collect()
}

/// Runs `lg serve` under `args.tool`, sends `args.messages` messages, stops
/// it, and writes a summary beside the profile.
pub fn daemon(root: &Path, args: &DaemonArgs) -> Result<()> {
    path::which("valgrind").context("install valgrind, such as `apt install valgrind`")?;
    let lg = build_lg_with(root, args.tool, &extra_features(args))?;
    let out = out_dir(root);
    fs::create_dir_all(&out)?;
    let home = out.join("home");
    if home.exists() {
        std::fs::remove_dir_all(&home).context("clearing the last profile home")?;
    }
    fs::create_dir_all(&home)?;
    let config = home.join("lg.toml");
    let mut text = String::from(DAEMON_CONFIG);
    if args.pages > 0 {
        text = pages::at_a_free_port(&text)?;
    }
    if args.durable {
        text.push_str(&replica::section(&home.join("replica")));
    }
    let rig = (args.pushes + args.rounds > 0)
        .then(|| pushes::Rig::start(root, &home))
        .transpose()?;
    if let Some(rig) = rig {
        text.push_str(&rig.section());
    }
    fs::write_string(&config, text)?;
    recalls::add_skills(&home, recalls::skills(args.skills, args.recalls))?;
    let socket = home.join("lg.sock");
    let log = out.join(format!("daemon.{}.stderr", args.tool.name()));

    let model = match (rig, args.answer) {
        (Some(rig), _) => Model::Pushes(rig),
        (None, 0) => Model::Offline,
        (None, pieces) => Model::Streams(args.wire, answers::serve(args.wire, pieces)?),
    };
    let start = Instant::now();
    let limit = Duration::from_secs(args.start_secs);
    if args.restart {
        // The messages of a restart run natively: only the next start is
        // under the tool.
        let mut serve = serve_command(Process::new(&lg), model, &home, &socket, &log)?;
        let mut filler = Daemon::spawn(&mut serve)?;
        wait_for(&socket, &mut filler, limit)?;
        send(&lg, &home, &socket, args.messages, topic_message)?;
        filler.stop()?;
        // A stopped daemon may leave its socket, and the wait below reads it.
        if socket.exists() {
            std::fs::remove_file(&socket).context("removing the last socket")?;
        }
    }
    let mut valgrind = Process::new("valgrind");
    valgrind.args(valgrind_args(args.tool, &out)).arg(&lg);
    let mut serve = serve_command(valgrind, model, &home, &socket, &log)?;
    println!("$ {serve:?}");
    let mut daemon = Daemon {
        child: serve.spawn().context("starting valgrind")?,
    };
    wait_for(&socket, &mut daemon, limit)?;
    println!("socket open after {:.1}s", start.elapsed().as_secs_f64());
    if rig.is_some() {
        ask(&lg, &home, &socket, &["chat", pushes::SYNC])?;
        if args.rounds > 0 {
            ask(
                &lg,
                &home,
                &socket,
                &["chat", &rounds::message(args.rounds)],
            )?;
        } else {
            send(&lg, &home, &socket, args.pushes, pushes::message)?;
            pushes::check(&home, args.pushes)?;
        }
    } else if !args.restart {
        let text = if args.recalls > 0 {
            topic_message
        } else {
            trip_message
        };
        send(&lg, &home, &socket, args.messages, text)?;
    }
    println!(
        "{} messages after {:.1}s",
        if rig.is_some() {
            args.pushes.max(1)
        } else {
            args.messages
        },
        start.elapsed().as_secs_f64()
    );
    owner_phases(&lg, &home, &socket, args)?;
    if args.recalls > 0 {
        let search = |n| ask(&lg, &home, &socket, &["recall", &topic_message(n)]).map(drop);
        let profiled = (args.tool == Tool::Callgrind).then_some((&out, daemon.child.id()));
        recalls::run(args.recalls, profiled, search)?;
    }
    if args.idle > 0 {
        std::thread::sleep(Duration::from_secs(args.idle));
        println!("idle for {}s", args.idle);
    }
    daemon.stop()?;
    summarize(&out, args)
}

/// Runs the messages to a side thread, the reads and the pages of `args`.
fn owner_phases(lg: &Path, home: &Path, socket: &Path, args: &DaemonArgs) -> Result<()> {
    if args.thread > 0 {
        ask(lg, home, socket, &["threads", "new", "Trip"])?;
    }
    for n in 0..args.thread {
        let id = format!("cli-thread-{n}");
        let text = trip_message(n);
        let to = ["--thread", threads::FIRST, "--message-id", &id];
        ask(lg, home, socket, &[&["chat", &text][..], &to].concat())?;
    }
    for _ in 0..args.reads {
        for (command, _) in OWNER_READS {
            ask(lg, home, socket, &[command])?;
        }
    }
    if args.pages > 0 {
        let mut tab = pages::Tab::sign_in(&ask(lg, home, socket, &["ui"])?)?;
        for _ in 0..args.pages {
            tab.visit()?;
        }
    }
    Ok(())
}

/// The model of the profiled daemon.
#[derive(Debug, Clone, Copy)]
enum Model {
    /// The offline model of `lg`. It answers in one piece.
    Offline,
    /// The server of `--answer` at this address.
    Streams(answers::Wire, std::net::SocketAddr),
    /// The server of `--pushes`, which calls the tools of the project.
    Pushes(pushes::Rig),
}

/// `lg serve` with `model` on the files of `home`, as arguments of
/// `runner`: `lg` itself, or valgrind with `lg` as its last argument.
fn serve_command(
    mut runner: Process,
    model: Model,
    home: &Path,
    socket: &Path,
    log: &Path,
) -> Result<Process> {
    runner.arg("--socket").arg(socket).arg("serve");
    match model {
        Model::Offline => runner.args(["--model", "offline"]),
        Model::Streams(wire, _) => runner.args(wire.args()),
        Model::Pushes(_) => runner.args(pushes::Rig::args()),
    };
    runner
        .arg("--config")
        .arg(home.join("lg.toml"))
        .arg("--db")
        .arg(home.join("lg.db"))
        // A clean environment: an `LG_*` variable of the shell, such as
        // `LG_MODEL` or `LG_REASONING`, would change the workload.
        .env_clear()
        .envs(path_env())
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("RUST_LOG", "warn")
        .stdin(Stdio::null())
        .stdout(File::create(log)?)
        .stderr(File::create(log)?.try_clone()?);
    match model {
        Model::Offline => {}
        Model::Streams(wire, at) => {
            runner.envs(wire.env(at));
        }
        Model::Pushes(rig) => {
            runner.envs(rig.env());
        }
    }
    Ok(runner)
}

/// The text of message `n` of a run. The texts differ in one number, so two
/// runs compare the cost of one message.
fn trip_message(n: u32) -> String {
    format!("Message {n}: remember that the Lisbon trip is in May.")
}

/// The text of message `n` before a restart. The vector index of the memory
/// compares the texts, so they spread over people, verbs and places, as
/// the messages of an owner do.
fn topic_message(n: u32) -> String {
    const PEOPLE: [&str; 7] = [
        "Ana",
        "Ben",
        "the dentist",
        "Chloe",
        "my landlord",
        "Dev",
        "Eli",
    ];
    const DOES: [&str; 5] = [
        "moved to",
        "called about",
        "works near",
        "wants to visit",
        "sold",
    ];
    const THINGS: [&str; 11] = [
        "the flat in Alfama",
        "a green bicycle",
        "the May trip",
        "the tax form",
        "a tea shop",
        "the old piano",
        "Porto",
        "the river walk",
        "the school run",
        "a blue car",
        "the garden",
    ];
    let pick = |words: &[&'static str]| words[n as usize % words.len()];
    format!(
        "Note {n}: {} {} {}.",
        pick(&PEOPLE),
        pick(&DOES),
        pick(&THINGS)
    )
}

/// Sends `messages` messages through `lg chat`, each with the text of
/// `text`.
fn send(
    lg: &Path,
    home: &Path,
    socket: &Path,
    messages: u32,
    text: fn(u32) -> String,
) -> Result<()> {
    for n in 0..messages {
        // The history counts only the messages of the CLI and the web, so
        // the id starts as theirs do.
        ask(
            lg,
            home,
            socket,
            &[
                "chat",
                &text(n),
                "--message-id",
                &format!("cli-profile-{n}"),
            ],
        )?;
    }
    Ok(())
}

/// The function of the daemon tick in a callgrind summary.
const TICK_FN: &str = "<lg::daemon::Daemon>::tick::{closure#0} ";

/// The function of one op, which is one message, in a callgrind summary.
const OP_FN: &str = "<lg::daemon::Daemon>::handle::{closure#0} ";

/// The work of one op, each with its label: the two reads of the
/// committed state, the model stack and the memory work. The read of the
/// stored log runs on a blocking thread, so it is not inside the append.
/// The append is async, and callgrind counts each poll as a call, so the
/// summary divides its cost by the ops.
///
/// The model stack is the chain of wrappers that the daemon puts around
/// the model. The engine calls the outermost one, the fact pass of a
/// default build. Its cost holds each rewrite of the request and the
/// answer of the offline model at the end.
const PER_OP: [(&str, &str); 4] = [
    ("state read", "<lg::daemon::Daemon>::op_state::{closure#0} "),
    (
        "model stack",
        "<lg::facts::PassModel as autumn_harvest_agent::model::AgentModel>::chat_stream::{closure#0} ",
    ),
    (
        "episode append",
        "<littleguy_stores::aletheia::AletheiaStores as autumn_harvest_agent::episode::EpisodeStore>::append::{closure#0} ",
    ),
    (
        "episode log read",
        "littleguy_stores::aletheia::read_log::<autumn_plugin_aletheiadb::tx::ReadTx> ",
    ),
];

/// The work of one tick, each with its label: the read of the next wake
/// of the runtime, and the look at the skills folder. An idle tick reads
/// the wake to learn whether one fell due, and looks at the folder to
/// learn whether a skill changed. The summary divides each cost by the
/// ticks.
const PER_TICK: [(&str, &str); 2] = [
    (
        "wake read",
        "<autumn_harvest_sqlite::runtime::SqliteRuntime>::next_wake_since ",
    ),
    ("skills look", "lg::skills::stamp "),
];

/// The commit count of the runtime database, which the idle tick reads
/// to learn whether anything changed since its last drive. A quiet tick
/// reads it more than once, and a page reads it for the next wake. The
/// summary prints the cost of one count and the counts of one tick.
const COMMIT_COUNT: &str = "<littleguy_stores::runtime_state::Commits>::count ";

/// The reads of the runtime database that an owner starts from a page or
/// from `lg`, each with its command and the function that reads. The
/// summary prints the cost of one read, which leaves out the page.
const OWNER_READS: [(&str, &str); 4] = [
    ("history", "lg::daemon::history::listing "),
    ("rhythm", "lg::daemon::rhythm::answer "),
    ("diary", "<littleguy_stores::runlog::RunLog>::slots "),
    ("spend", "<littleguy_stores::runlog::RunLog>::usage "),
];

/// The background flusher of the write-ahead log of the memory store, and
/// the drain that each of its wakes runs. The flusher runs on its own
/// thread for the life of the daemon, outside each op and each tick. It
/// wakes on a timer whether or not a write waits, so an idle daemon pays
/// for it every second. The summary prints its whole cost and its wakes.
const FLUSHER: (&str, &str) = (
    "<aletheiadb::storage::wal::concurrent_system::ConcurrentWalSystem>::flush_loop ",
    "<aletheiadb::storage::wal::concurrent_system::BackgroundFlusher>::drain_and_flush ",
);

/// The fill of the vector index of the memory: it adds the vector of each
/// node to the index, one HNSW insert each. A start runs it.
const INDEX_FILL: &str = "<aletheiadb::storage::current::CurrentStorage>::fill_vector_index ";

/// The insert of one vector into the index.
const INDEX_ADD: &str =
    "<aletheiadb::index::vector::hnsw::HnswIndex as aletheiadb::index::vector::VectorIndex>::add ";

/// The lines of the summary of a restart: its whole cost, then the fills
/// of the vector index and the vectors that they added.
pub fn restart_lines(tree: &str) -> String {
    let total = tree
        .lines()
        .find(|line| line.contains("PROGRAM TOTALS"))
        .and_then(|line| line.split_whitespace().next())
        .map_or_else(|| String::from("?"), |count| count.replace(',', ""));
    let fills = match per_call(tree, INDEX_FILL) {
        Some((cost, fills)) => {
            let vectors = per_call(tree, INDEX_ADD).map_or(0, |(_, calls)| calls);
            format!("index fills: {fills}, {vectors} vectors added, {cost} instructions")
        }
        None => String::from("index fills: none"),
    };
    format!("restart: {total} instructions\n{fills}")
}

/// The inclusive cost and the call count of the function `name` in a
/// `callgrind_annotate --inclusive=yes --tree=caller` summary.
///
/// The flat summary of valgrind 3.22 prints no call counts. The caller
/// tree does: each block lists the callers of one function with their
/// counts, then the function itself on a line marked `*`. The calls are the
/// sum of the counts of its callers.
///
/// ```text
///  78,746,718 (18.38%)  < file:caller (34x) [object]
///  78,746,718 (18.38%)  *  file:name [object]
/// ```
pub fn per_call(tree: &str, name: &str) -> Option<(u64, u64)> {
    let mut calls = 0;
    for line in tree.lines() {
        let cost = line.split_whitespace().next();
        let rest = line
            .split_once("%)")
            .map_or("", |(_, rest)| rest.trim_start());
        if let Some(caller) = rest.strip_prefix('<') {
            calls += count_of(caller).unwrap_or(0);
        } else if let Some(function) = rest.strip_prefix('*') {
            // Callgrind may split one function across two lines, one with
            // the object and one without. Only one of them has callers.
            let named = function.contains(name) || function.trim_end().ends_with(name.trim_end());
            if named && calls > 0 {
                let cost: u64 = cost?.replace(',', "").parse().ok()?;
                return Some((cost, calls));
            }
            calls = 0;
        } else {
            calls = 0;
        }
    }
    None
}

/// The line of the summary on the memory flusher: its whole cost and its
/// wakes, or none when the run started no flusher.
pub fn flusher_line(tree: &str) -> String {
    let (loop_fn, wake_fn) = FLUSHER;
    match per_call(tree, loop_fn) {
        Some((cost, _)) => {
            let wakes = per_call(tree, wake_fn).map_or(0, |(_, calls)| calls);
            format!("memory flusher: {cost} instructions, {wakes} wakes")
        }
        None => String::from("memory flusher: none"),
    }
}

/// The line of the summary on the commit count: the cost of one count and
/// the counts of one tick, over `ticks` ticks. It gives none when the run
/// counted nothing or ticked never.
pub fn commit_line(tree: &str, ticks: u64) -> Option<String> {
    let (cost, calls) = per_call(tree, COMMIT_COUNT)?;
    if ticks == 0 {
        return None;
    }
    Some(format!(
        "commit count: {} instructions each, {}.{:02} per tick",
        cost / calls,
        calls / ticks,
        calls % ticks * 100 / ticks
    ))
}

/// The lines of the summary on the reads of the owner, one for each read
/// that the run made.
pub fn read_lines(tree: &str) -> Vec<String> {
    OWNER_READS
        .iter()
        .filter_map(|(command, name)| {
            let (cost, calls) = per_call(tree, name)?;
            Some(format!(
                "{command} read: {calls} calls, {} instructions each",
                cost / calls
            ))
        })
        .collect()
}

/// The call count `(7x)` at the end of a line of a callgrind tree.
fn count_of(line: &str) -> Option<u64> {
    let (_, tail) = line.rsplit_once(" (")?;
    tail.split_once("x)")?.0.replace(',', "").parse().ok()
}

/// Prints where the profile is, and for callgrind writes the top functions
/// by inclusive cost to `daemon.callgrind.txt`.
fn summarize(out: &Path, args: &DaemonArgs) -> Result<()> {
    match args.tool {
        Tool::Callgrind => {
            let profile = if args.recalls > 0 {
                recalls::profile(out)
            } else {
                out.join("daemon.callgrind.out")
            };
            let summary = sh::cmd("callgrind_annotate")
                .args(["--inclusive=yes", "--threshold=99"])
                .arg(&profile)
                .output()?;
            let text = out.join("daemon.callgrind.txt");
            fs::write_string(&text, &summary)?;
            let mut head = String::new();
            for line in summary.lines().take(60) {
                let _ = writeln!(head, "{line}");
            }
            // The tick count follows the wall clock, so the cost of one
            // tick is the number to compare across runs. Only the caller
            // tree counts the calls.
            let tree = sh::cmd("callgrind_annotate")
                .args(["--inclusive=yes", "--tree=caller", "--threshold=100"])
                .arg(&profile)
                .output()?;
            if let Some((cost, calls)) = per_call(&tree, TICK_FN) {
                let _ = writeln!(
                    head,
                    "tick: {calls} calls, {} instructions each",
                    cost / calls
                );
                for (label, name) in PER_TICK {
                    if let Some((cost, _)) = per_call(&tree, name) {
                        let _ = writeln!(head, "{label}: {} instructions per tick", cost / calls);
                    }
                }
                if let Some(line) = commit_line(&tree, calls) {
                    let _ = writeln!(head, "{line}");
                }
            }
            let _ = writeln!(head, "{}", flusher_line(&tree));
            if args.restart {
                let _ = writeln!(head, "{}", restart_lines(&tree));
            }
            if let Some((cost, ops)) = per_call(&tree, OP_FN) {
                let _ = writeln!(head, "op: {ops} calls, {} instructions each", cost / ops);
                for (label, name) in PER_OP {
                    if let Some((cost, _)) = per_call(&tree, name) {
                        let _ = writeln!(head, "{label}: {} instructions per op", cost / ops);
                    }
                }
            }
            for line in answers::line(&tree, args.wire, args.messages, args.answer)
                .into_iter()
                .chain(read_lines(&tree))
                .chain(pages::lines(&tree, args.pages))
                .chain(threads::lines(&tree, args.thread))
                .chain(replica::lines(&tree))
                .chain(pushes::lines(&tree, args.pushes))
                .chain(rounds::lines(&tree, args.rounds))
                .chain(recalls::line(&tree, args.recalls))
            {
                let _ = writeln!(head, "{line}");
            }
            println!(
                "{head}\nprofile: {}\nsummary: {}",
                profile.display(),
                text.display()
            );
        }
        Tool::Dhat => {
            let profile = out.join("daemon.dhat.json");
            let dhat: serde_json::Value = serde_json::from_str(&fs::read_string(&profile)?)
                .context("reading the DHAT profile")?;
            let summary = dhat_summary(&dhat, 25);
            let text = out.join("daemon.dhat.txt");
            fs::write_string(&text, &summary)?;
            println!(
                "{summary}\nprofile: {} (open it in dh_view.html)\nsummary: {}",
                profile.display(),
                text.display()
            );
        }
        Tool::Memcheck => {
            let report = out.join("daemon.memcheck.log");
            let text = fs::read_string(&report)?;
            let summary: Vec<&str> = text
                .lines()
                .filter(|line| line.contains("ERROR SUMMARY") || line.contains("definitely lost"))
                .collect();
            println!("{}\nreport: {}", summary.join("\n"), report.display());
        }
    }
    Ok(())
}

/// The files of the standard library that allocate for a caller. A frame
/// of an inlined call names its file without its path, so the base name
/// is compared.
const ALLOCATOR_FILES: [&str; 10] = [
    "alloc.rs",
    "raw_vec.rs",
    "mod.rs",
    "string.rs",
    "boxed.rs",
    "slice.rs",
    "borrow.rs",
    "spec_from_iter.rs",
    "spec_from_iter_nested.rs",
    "spec_from_elem.rs",
];

/// Whether a DHAT frame is inside the allocator or the standard library,
/// so the allocation site is a caller of it. A frame reads
/// `0x1F530: name (file.rs:12)`.
fn is_allocator_frame(frame: &str) -> bool {
    let function = frame.split_once(": ").map_or(frame, |(_, rest)| rest);
    let file = function
        .rsplit_once(" (")
        .map(|(_, location)| location.split(':').next().unwrap_or(location))
        .unwrap_or_default();
    let library = ["library/alloc/", "library/core/", "library/std/"]
        .iter()
        .any(|path| file.contains(path));
    let generic = !file.contains('/') && ALLOCATOR_FILES.contains(&file);
    library
        || generic
        || [
            "malloc",
            "realloc",
            "calloc",
            "alloc_impl",
            "UnknownInlinedFun",
            "[root]",
            "???",
            "__rust",
        ]
        .iter()
        .any(|name| function.starts_with(name))
}

/// The totals of a DHAT profile and its `top` allocation sites by block
/// count. A site is the first frame outside the allocator and the standard
/// library, so many program points of one caller add up.
pub fn dhat_summary(dhat: &serde_json::Value, top: usize) -> String {
    let frames: Vec<&str> = dhat["ftbl"]
        .as_array()
        .map(|table| table.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let mut sites: std::collections::BTreeMap<&str, (u64, u64)> = std::collections::BTreeMap::new();
    let (mut blocks, mut bytes) = (0, 0);
    for point in dhat["pps"].as_array().into_iter().flatten() {
        let point_blocks = point["tbk"].as_u64().unwrap_or(0);
        let point_bytes = point["tb"].as_u64().unwrap_or(0);
        blocks += point_blocks;
        bytes += point_bytes;
        let site = point["fs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|index| index.as_u64().and_then(|i| usize::try_from(i).ok()))
            .filter_map(|index| frames.get(index).copied())
            .find(|frame| !is_allocator_frame(frame))
            .unwrap_or("(no frame outside the allocator)");
        let entry = sites.entry(site).or_default();
        entry.0 += point_blocks;
        entry.1 += point_bytes;
    }
    let mut ranked: Vec<(&str, (u64, u64))> = sites.into_iter().collect();
    ranked.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    let mut text = format!("{blocks} blocks, {bytes} bytes in all\nblocks     bytes  site\n");
    for (site, (site_blocks, site_bytes)) in ranked.into_iter().take(top) {
        let site = site.split_once(": ").map_or(site, |(_, rest)| rest);
        let _ = writeln!(text, "{site_blocks:>6} {site_bytes:>9}  {site}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<String> {
        ["web", ALLOCATOR_FEATURE, "skills"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn callgrind_builds_the_lg_that_an_owner_runs() {
        assert_eq!(
            feature_args(Tool::Callgrind, &defaults(), &[]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn dhat_and_memcheck_build_lg_on_the_allocator_of_the_c_library() {
        for tool in [Tool::Dhat, Tool::Memcheck] {
            assert_eq!(
                feature_args(tool, &defaults(), &[]),
                ["--no-default-features", "--features", "web,skills"],
                "{}",
                tool.name()
            );
        }
    }

    #[test]
    fn a_build_adds_the_features_that_it_is_asked_for() {
        assert_eq!(
            feature_args(Tool::Callgrind, &defaults(), &[replica::FEATURE]),
            ["--features", "durability"]
        );
        assert_eq!(
            feature_args(Tool::Dhat, &defaults(), &[replica::FEATURE]),
            [
                "--no-default-features",
                "--features",
                "web,skills,durability"
            ]
        );
    }

    #[test]
    fn lg_allocates_with_mimalloc_by_default() -> Result<()> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("crates")
            .join("littleguy")
            .join("Cargo.toml");
        let text = std::fs::read_to_string(manifest)?;
        let default = text
            .lines()
            .find(|line| line.starts_with("default = ["))
            .context("no default features")?;
        assert!(
            default.contains(&format!("\"{ALLOCATOR_FEATURE}\"")),
            "{default}"
        );
        assert!(
            text.lines()
                .any(|line| line == format!("{ALLOCATOR_FEATURE} = [\"dep:mimalloc\"]")),
            "the feature turns on the crate"
        );
        Ok(())
    }

    fn bench_args(tools: Vec<Tool>) -> BenchArgs {
        BenchArgs {
            tools,
            save_baseline: None,
            baseline: None,
            fail_over: None,
            filter: None,
        }
    }

    #[test]
    fn per_call_reads_the_cost_and_the_calls_of_one_function() {
        // The shape of `callgrind_annotate --tree=caller` in valgrind 3.22.
        let tree = "\
355,459,434 (100.0%)  PROGRAM TOTALS

213,082,500 ( 8.42%)  *  /src/poll_fn.rs:<PollFn<while_busy<Box<<lg::daemon::Daemon>::tick::{closure#0}>>>> as Future>::poll [/lg]

200,000,000 ( 7.90%)  < /src/future.rs:<PollFn<while_busy<..>> as Future>::poll (20x) [/lg]
 13,082,439 ( 0.52%)  < /src/serve.rs:serve::{closure#0} (6x) [/lg]
213,082,439 ( 8.42%)  *  /src/daemon.rs:<lg::daemon::Daemon>::tick::{closure#0} [/lg]

  1,350 ( 0.00%)  < /src/daemon.rs:<lg::daemon::Daemon>::tick::{closure#0} (25x) [/lg]
  1,350 ( 0.00%)  *  /src/gate.rs:<lg::daemon::Daemon>::settle::{closure#0} [/lg]
";
        assert_eq!(per_call(tree, TICK_FN), Some((213_082_439, 26)));
        assert_eq!(per_call(tree, "nothing::here "), None);
    }

    #[test]
    fn the_restart_lines_count_the_fills_and_the_vectors() {
        let tree = "\
711,669,318 (100.0%)  PROGRAM TOTALS

320,899,240 (45.09%)  < /src/current.rs:<aletheiadb::db::AletheiaDB>::rebuild_vector_index (2x) [/lg]
100,146,852 (14.07%)  < /src/vector.rs:<aletheiadb::db::AletheiaDB>::enable_temporal_vector_index_impl (1x) [/lg]
421,046,092 (59.16%)  *  /src/current.rs:<aletheiadb::storage::current::CurrentStorage>::fill_vector_index [/lg]

419,813,883 (58.99%)  < /src/current.rs:<aletheiadb::storage::current::CurrentStorage>::fill_vector_index (945x) [/lg]
419,813,883 (58.99%)  *  /src/hnsw.rs:<aletheiadb::index::vector::hnsw::HnswIndex as aletheiadb::index::vector::VectorIndex>::add [/lg]
";
        assert_eq!(
            restart_lines(tree),
            "restart: 711669318 instructions\n\
             index fills: 3, 945 vectors added, 421046092 instructions"
        );
        assert_eq!(
            restart_lines("9 (100.0%)  PROGRAM TOTALS\n"),
            "restart: 9 instructions\nindex fills: none"
        );
    }

    #[test]
    fn the_messages_before_a_restart_differ() {
        let texts: std::collections::BTreeSet<String> = (0..385)
            .map(|n| {
                topic_message(n)
                    .split_once(": ")
                    .map(|(_, rest)| rest.to_owned())
            })
            .map(Option::unwrap_or_default)
            .collect();
        assert_eq!(texts.len(), 385, "each text of 7 x 5 x 11 comes once");
    }

    #[test]
    fn per_call_skips_a_function_without_calls() {
        let tree = "12 ( 0.00%)  *  /src/daemon.rs:<lg::daemon::Daemon>::tick::{closure#0} [/lg]\n";
        assert_eq!(per_call(tree, TICK_FN), None);
    }

    #[test]
    fn per_call_reads_the_line_of_a_function_that_has_callers() {
        // One function on two lines: one without the object, with callers,
        // and one with the object, without callers.
        let tree = "\
 78,722,329 (18.37%)  < /src/future.rs:<PollFn<..> as Future>::poll (34x)
 78,722,329 (18.37%)  *  /home/src/daemon.rs:<lg::daemon::Daemon>::tick::{closure#0}

 78,700,101 (18.36%)  *  src/daemon.rs:<lg::daemon::Daemon>::tick::{closure#0} [/lg]
";
        assert_eq!(per_call(tree, TICK_FN), Some((78_722_329, 34)));
    }

    #[test]
    fn the_flusher_line_reads_the_cost_and_the_wakes_of_the_flusher() {
        // The shape of the flusher thread in `--tree=caller` of valgrind 3.22.
        let tree = "\
 14,624,832 ( 5.88%)  < /src/concurrent_system.rs:__rust_begin_short_backtrace::<..> (1x) [/lg]
 14,624,832 ( 5.88%)  *  /src/concurrent_system.rs:<aletheiadb::storage::wal::concurrent_system::ConcurrentWalSystem>::flush_loop [/lg]

 12,690,158 ( 5.10%)  < /src/concurrent_system.rs:<aletheiadb::storage::wal::concurrent_system::ConcurrentWalSystem>::flush_loop (5,991x) [/lg]
 12,690,158 ( 5.10%)  *  /src/concurrent_system.rs:<aletheiadb::storage::wal::concurrent_system::BackgroundFlusher>::drain_and_flush [/lg]
";
        assert_eq!(
            flusher_line(tree),
            "memory flusher: 14624832 instructions, 5991 wakes"
        );
        assert_eq!(flusher_line(""), "memory flusher: none");
    }

    #[test]
    fn the_commit_line_reads_the_cost_of_one_count_and_the_counts_of_a_tick() {
        // The shape of the count in `--tree=caller` of valgrind 3.22.
        let tree = "\
  1,300,000 ( 0.55%)  < /src/daemon.rs:<lg::daemon::Daemon>::commit_count (120x) [/lg]
    700,000 ( 0.30%)  < /src/daemon.rs:<lg::daemon::Daemon>::commit_count (80x) [/lg]
  2,000,000 ( 0.85%)  *  /src/runtime_state.rs:<littleguy_stores::runtime_state::Commits>::count [/lg]

  1,900,000 ( 0.80%)  < /src/runtime_state.rs:<littleguy_stores::runtime_state::Commits>::count (200x) [/lg]
  1,900,000 ( 0.80%)  *  /src/pragma.rs:<rusqlite::Connection>::pragma_query_value::<i64, <littleguy_stores::runtime_state::Commits>::count::{closure#1}> [/lg]
";
        assert_eq!(
            commit_line(tree, 64).as_deref(),
            Some("commit count: 10000 instructions each, 3.12 per tick")
        );
        assert_eq!(commit_line(tree, 0), None);
        assert_eq!(commit_line("", 64), None);
    }

    #[test]
    fn the_read_lines_give_the_cost_of_each_read_that_ran() {
        // The shape of `--tree=caller` in valgrind 3.22.
        let tree = "\
 90,000,000 ( 8.00%)  < /src/reads.rs:<lg::daemon::reads::View>::past (10x) [/lg]
 90,000,000 ( 8.00%)  *  /src/daemon/history.rs:lg::daemon::history::listing [/lg]

 50,000,000 ( 4.00%)  < /src/task.rs:lg::daemon::diary::answer::{closure#0}::{closure#1} (10x) [/lg]
 50,000,000 ( 4.00%)  *  /src/runlog.rs:<littleguy_stores::runlog::RunLog>::slots [/lg]
";
        assert_eq!(
            read_lines(tree),
            [
                "history read: 10 calls, 9000000 instructions each",
                "diary read: 10 calls, 5000000 instructions each",
            ]
        );
        assert_eq!(read_lines(""), [] as [String; 0]);
    }

    #[test]
    fn the_lock_names_the_runner_version() {
        let lock = "[[package]]\nname = \"gungraun\"\nversion = \"0.20.1\"\n";
        assert_eq!(locked_version(lock, "gungraun").as_deref(), Some("0.20.1"));
        assert_eq!(locked_version(lock, "gungraun-runner"), None);
    }

    #[test]
    fn the_repository_locks_gungraun() {
        let lock = std::fs::read_to_string(crate::repo_root().join("Cargo.lock")).unwrap();
        assert!(locked_version(&lock, "gungraun").is_some());
    }

    #[test]
    fn callgrind_alone_sets_no_tools() {
        assert_eq!(
            bench_env(&bench_args(vec![Tool::Callgrind])).unwrap(),
            vec![]
        );
        let env = bench_env(&bench_args(vec![Tool::Dhat, Tool::Memcheck])).unwrap();
        assert_eq!(env, vec![("GUNGRAUN_TOOLS", "dhat,memcheck".to_owned())]);
    }

    #[test]
    fn a_limit_needs_a_baseline() {
        let mut args = bench_args(vec![]);
        args.fail_over = Some(2.0);
        assert!(bench_env(&args).is_err());
        args.baseline = Some("main".to_owned());
        let env = bench_env(&args).unwrap();
        assert!(env.contains(&("GUNGRAUN_BASELINE", "main".to_owned())));
        assert!(env.contains(&("GUNGRAUN_CALLGRIND_LIMITS", "ir=2%".to_owned())));
    }

    #[test]
    fn each_tool_writes_under_the_profile_directory() {
        let out = Path::new("/t");
        for tool in [Tool::Callgrind, Tool::Dhat, Tool::Memcheck] {
            let args = valgrind_args(tool, out);
            assert_eq!(args[0], format!("--tool={}", tool.name()));
            assert!(
                args.iter().any(|arg| arg.contains("/t/daemon.")),
                "{tool:?}"
            );
        }
        assert!(valgrind_args(Tool::Memcheck, out).contains(&"--leak-check=full".to_owned()));
    }

    #[test]
    fn dhat_sites_skip_the_allocator_and_add_up() {
        let dhat = serde_json::json!({
            "ftbl": [
                "[root]",
                "0x4: alloc (alloc.rs:130)",
                "0x1: alloc_impl (library/alloc/src/alloc.rs:424)",
                "0x2: lg::daemon::open (daemon.rs:10)",
                "0x3: autumn_web::router::build (router.rs:5)",
            ],
            "pps": [
                {"tb": 100, "tbk": 2, "fs": [1, 2, 3]},
                {"tb": 50, "tbk": 3, "fs": [2, 4]},
                {"tb": 10, "tbk": 1, "fs": [3]},
            ],
        });
        let summary = dhat_summary(&dhat, 5);
        assert!(
            summary.starts_with("6 blocks, 160 bytes in all"),
            "{summary}"
        );
        let lines: Vec<&str> = summary.lines().skip(2).collect();
        assert!(
            lines[0].ends_with("lg::daemon::open (daemon.rs:10)"),
            "{summary}"
        );
        assert!(lines[0].trim_start().starts_with("3 "), "{summary}");
        assert!(
            lines[1].ends_with("autumn_web::router::build (router.rs:5)"),
            "{summary}"
        );
    }

    #[test]
    fn the_daemon_config_reaches_no_network() {
        assert!(DAEMON_CONFIG.contains("web_fetch = false"));
        assert!(DAEMON_CONFIG.contains("web_search = false"));
        assert!(DAEMON_CONFIG.contains("127.0.0.1:0"));
    }
}
