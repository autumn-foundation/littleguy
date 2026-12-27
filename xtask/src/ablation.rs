//! `cargo xtask harness-ablation`: a paired comparison of configs (ADR
//! `the-harness-fits-the-model`).
//!
//! arXiv 2609.20804 found that no part of a harness helps every model. So
//! a default of littleguy changes for an agent only after a table on its
//! own model says so. This command makes that table:
//!
//! - It writes the base config and one variant per `--set`. Each variant
//!   differs from the base in that one key.
//! - It runs each config on the same Harbor tasks with `harbor run`. The
//!   config goes to `lg run` as the text of `LG_CONFIG_TOML`, so the agent
//!   of the Harbor arguments must pass that variable through.
//! - `--variant` adds a whole config, for a change that needs many keys at
//!   once. `--rival` adds another harness, so littleguy meets it on the
//!   same tasks (ADR `a-harness-that-decides-less`).
//! - With `--lg`, it brings its own Harbor agent ([`harbor_agent`]).
//! - It reads the reward, the tokens and the cost of each trial, and pairs
//!   the arms by task. The passes get an exact sign-flip test, which is the
//!   exact `McNemar` test with one run per task. The costs get an exact
//!   signed-rank test. Benjamini-Hochberg adjusts both over the
//!   comparisons of the run.
//! - It writes one table per comparison to `docs/harness-ablations/`.
//!
//! The owner runs it and pays for it. CI never runs it. It refuses to start
//! with no model key in the environment, and it prints the cost estimate
//! and stops until `--yes`. `--from` reads the jobs of an earlier run and
//! runs nothing. It matches each `--set` to the job that ran the same
//! config, so the order and the count of the `--set` arguments are free. It
//! refuses a `--set` with no saved job.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use smop::prelude::*;

mod arms;
mod harbor_agent;
mod stats;

use arms::{Arm, BASE, check_job_is_free, config_file, file_part, job_name, match_jobs};
use stats::{benjamini_hochberg, sign_flip, signed_rank};

/// The environment variables of a model key. One of them must be set.
const MODEL_KEYS: [&str; 3] = ["OPENROUTER_API_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"];

/// The variable that `lg run` reads its config text from.
const CONFIG_TEXT_VAR: &str = "LG_CONFIG_TOML";

/// The folder of the tables, from the root of the repository.
const TABLES: &str = "docs/harness-ablations";

/// Arguments of `cargo xtask harness-ablation`.
#[derive(Debug, Args)]
pub struct AblationArgs {
    /// The Harbor task set: a folder of tasks, as `harbor run -p` takes it.
    #[arg(long)]
    pub tasks: PathBuf,
    /// The base `lg.toml`.
    #[arg(long)]
    pub config: PathBuf,
    /// One variant: a dotted key and a TOML value, such as
    /// `plan.enabled=false`. Give it once per key.
    #[arg(long = "set", required_unless_present_any = ["variants", "rivals"])]
    pub sets: Vec<String>,
    /// One variant with a config of its own: `NAME=FILE`, such as
    /// `bare=bare.toml`.
    #[arg(long = "variant")]
    pub variants: Vec<String>,
    /// Another harness on the same tasks: `NAME=FILE`. The TOML file holds
    /// `args`, its own arguments of `harbor run`, such as its `--agent`.
    #[arg(long = "rival")]
    pub rivals: Vec<String>,
    /// The Linux `lg` that runs in each task container. The command then
    /// brings its own Harbor agent. Without it, name an agent after `--`.
    #[arg(long)]
    pub lg: Option<PathBuf>,
    /// One task of the set, by name. Repeat it for more. Without it, each
    /// task of the folder runs, up to `--limit`.
    #[arg(long = "task")]
    pub only: Vec<String>,
    /// The runs of each task under each arm.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub samples: u32,
    /// The model, as the table names it, such as `nemotron-3-30b`.
    #[arg(long)]
    pub model: String,
    /// The most tasks of each config. The light set of the leaderboard
    /// has 20.
    #[arg(long, default_value_t = 20)]
    pub limit: u32,
    /// The input price of the model, in USD per million tokens.
    #[arg(long)]
    pub price_in: f64,
    /// The output price of the model, in USD per million tokens.
    #[arg(long)]
    pub price_out: f64,
    /// The price of a cached input token, in USD per million. With it, each
    /// cost comes from the tokens of the trial and these prices, so two
    /// harnesses meet on one price list. Without it, a cost is what the
    /// harness reported.
    #[arg(long)]
    pub price_cached: Option<f64>,
    /// The input tokens of one task, for the estimate.
    #[arg(long, default_value_t = 500_000)]
    pub input_tokens: u64,
    /// The part of the input tokens that the cache holds, for the estimate.
    /// It counts only with `--price-cached`.
    #[arg(long, default_value_t = 0.8)]
    pub cached_share: f64,
    /// The output tokens of one task, for the estimate.
    #[arg(long, default_value_t = 20_000)]
    pub output_tokens: u64,
    /// Run after the estimate. Without it, the command stops there.
    #[arg(long)]
    pub yes: bool,
    /// Read the jobs of an earlier run from this folder, and run nothing.
    #[arg(long)]
    pub from: Option<PathBuf>,
    /// More arguments of `harbor run`, such as the agent, after `--`.
    #[arg(last = true)]
    pub harbor: Vec<String>,
}

/// `n` as a float. A count here stays far under `u32::MAX`, so the cast
/// through `u32` loses nothing that matters, and a larger count saturates.
fn float(n: impl TryInto<u32>) -> f64 {
    f64::from(n.try_into().unwrap_or(u32::MAX))
}

/// The cost estimate of a run, in USD.
#[must_use]
pub fn estimate(args: &AblationArgs, arms: usize, tasks: usize) -> f64 {
    let input = float(args.input_tokens);
    let cached = args.price_cached.map_or(0.0, |_| input * args.cached_share);
    let per_task = (input - cached).mul_add(
        args.price_in,
        cached.mul_add(
            args.price_cached.unwrap_or(0.0),
            float(args.output_tokens) * args.price_out,
        ),
    ) / 1_000_000.0;
    per_task * float(arms) * float(tasks) * float(args.samples)
}

/// The prices of a million tokens, in USD.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prices {
    /// An input token that the cache does not hold.
    pub input: f64,
    /// An input token from the cache.
    pub cached: f64,
    /// An output token.
    pub output: f64,
}

/// One trial: one run of one task under one arm.
#[derive(Debug, Clone, PartialEq)]
pub struct Trial {
    /// Whether the verifier passed the task.
    pub passed: bool,
    /// Whether the trial broke outside the task: Harbor recorded an
    /// exception, or no verifier ran.
    pub broken: bool,
    /// The cost of the trial, when it is known.
    pub cost: Option<f64>,
    /// The model calls of the trial, when the harness counts them.
    pub turns: Option<u64>,
}

/// The task of a trial folder: its name up to `__`.
fn task_of(folder: &str) -> &str {
    folder.split_once("__").map_or(folder, |(task, _)| task)
}

/// The JSON of the file at `path`, when it reads.
fn json_of(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The reward of a trial folder: `verifier/reward.txt`, or the reward of
/// the verifier in `result.json`.
fn reward(trial: &Path, result: Option<&Value>) -> Option<f64> {
    if let Ok(text) = std::fs::read_to_string(trial.join("verifier").join("reward.txt"))
        && let Ok(reward) = text.trim().parse::<f64>()
    {
        return Some(reward);
    }
    result?
        .pointer("/verifier_result/rewards/reward")
        .and_then(Value::as_f64)
}

/// The cost and the agent steps of an ATIF trajectory.
#[must_use]
pub fn metrics(trajectory: &Value) -> (Option<f64>, Option<u64>) {
    let cost = trajectory
        .pointer("/final_metrics/total_cost_usd")
        .and_then(Value::as_f64);
    let turns = trajectory
        .get("steps")
        .and_then(Value::as_array)
        .map(|steps| {
            steps
                .iter()
                .filter(|step| step.get("source").and_then(Value::as_str) == Some("agent"))
                .count() as u64
        });
    (cost, turns)
}

/// The cost of the tokens that `result` counts, at `prices`. Harbor counts
/// the cached tokens inside the input tokens.
fn priced(result: &Value, prices: Prices) -> Option<f64> {
    let count = |name: &str| {
        result
            .pointer(&format!("/agent_result/{name}"))
            .and_then(Value::as_u64)
    };
    let input = float(count("n_input_tokens")?);
    let cached = float(count("n_cache_tokens").unwrap_or(0)).min(input);
    let output = float(count("n_output_tokens")?);
    let usd = (input - cached).mul_add(
        prices.input,
        cached.mul_add(prices.cached, output * prices.output),
    );
    Some(usd / 1_000_000.0)
}

/// The trial in the folder `path`.
fn trial(path: &Path, prices: Option<Prices>) -> Trial {
    let result = json_of(&path.join("result.json"));
    let trajectory = json_of(&path.join("agent").join("trajectory.json"));
    let (reported, steps) = trajectory.as_ref().map_or((None, None), metrics);
    let agent = |name: &str| result.as_ref()?.pointer(&format!("/agent_result/{name}"));
    let reward = reward(path, result.as_ref());
    let raised = result
        .as_ref()
        .and_then(|result| result.get("exception_info"))
        .is_some_and(|info| !info.is_null());
    Trial {
        passed: reward.is_some_and(|reward| reward >= 1.0),
        broken: raised || reward.is_none(),
        // One price list for each arm. A trial with no count of its
        // tokens has no cost then, never one from another list.
        cost: prices.map_or_else(
            || reported.or_else(|| agent("cost_usd").and_then(Value::as_f64)),
            |prices| result.as_ref().and_then(|result| priced(result, prices)),
        ),
        turns: agent("metadata/turn").and_then(Value::as_u64).or(steps),
    }
}

/// The trials of a Harbor job folder by task, in task order. A trial with
/// no reward counts as failed: the agent or the verifier broke.
///
/// # Errors
///
/// Fails when the folder does not read.
pub fn trials(job: &Path, prices: Option<Prices>) -> Result<BTreeMap<String, Vec<Trial>>> {
    let mut out: BTreeMap<String, Vec<Trial>> = BTreeMap::new();
    for entry in std::fs::read_dir(job).with_context(|| format!("reading {}", job.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        out.entry(task_of(&name).to_owned())
            .or_default()
            .push(trial(&entry.path(), prices));
    }
    Ok(out)
}

/// The runs of one task under one arm, summed up.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The runs that passed.
    pub passes: u32,
    /// The runs.
    pub runs: u32,
    /// The runs that broke outside the task.
    pub broken: u32,
    /// The mean cost of the runs with a known cost.
    pub cost: Option<f64>,
    /// The mean turns of the runs that count them.
    pub turns: Option<f64>,
}

impl Outcome {
    /// The outcome of `trials`.
    #[must_use]
    pub fn of(trials: &[Trial]) -> Self {
        let count = |keep: fn(&Trial) -> bool| {
            u32::try_from(trials.iter().filter(|trial| keep(trial)).count()).unwrap_or(u32::MAX)
        };
        Self {
            passes: count(|trial| trial.passed),
            runs: count(|_| true),
            broken: count(|trial| trial.broken),
            cost: mean(trials.iter().map(|trial| trial.cost)),
            turns: mean(trials.iter().map(|trial| trial.turns.map(float))),
        }
    }
}

/// One paired comparison of two arms.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// The tasks with a trial under both arms, with each outcome.
    pub pairs: Vec<(String, Outcome, Outcome)>,
    /// The tasks that passed more often under the first arm.
    pub better_a: usize,
    /// The tasks that passed more often under the second arm.
    pub better_b: usize,
    /// The exact p-value of the passes.
    pub p: f64,
    /// The cost of the second arm as a part of the first: the geometric
    /// mean over the tasks, so no single task decides it.
    pub cost_ratio: Option<f64>,
    /// The exact p-value of the costs.
    pub cost_p: f64,
}

/// The comparison of the arms `a` and `b`, paired by task. A task with a
/// trial under only one arm is left out.
#[must_use]
pub fn compare(a: &BTreeMap<String, Vec<Trial>>, b: &BTreeMap<String, Vec<Trial>>) -> Comparison {
    let pairs: Vec<(String, Outcome, Outcome)> = a
        .iter()
        .filter_map(|(task, trials)| {
            b.get(task)
                .map(|other| (task.clone(), Outcome::of(trials), Outcome::of(other)))
        })
        .collect();
    // Cross products, so a task with a lost run still compares two rates.
    let passes: Vec<i64> = pairs
        .iter()
        .map(|(_, a, b)| {
            i64::from(b.passes) * i64::from(a.runs) - i64::from(a.passes) * i64::from(b.runs)
        })
        .collect();
    let costs: Vec<f64> = pairs
        .iter()
        .filter_map(|(_, a, b)| Some((b.cost? / a.cost?).ln()))
        .filter(|log| log.is_finite())
        .collect();
    Comparison {
        better_a: passes.iter().filter(|d| **d < 0).count(),
        better_b: passes.iter().filter(|d| **d > 0).count(),
        p: sign_flip(&passes),
        cost_ratio: mean(costs.iter().copied().map(Some)).map(f64::exp),
        cost_p: signed_rank(&costs),
        pairs,
    }
}

/// The mean of the known values of `values`, or `None` with none.
fn mean(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let known: Vec<f64> = values.flatten().collect();
    (!known.is_empty()).then(|| known.iter().sum::<f64>() / float(known.len()))
}

/// A cell of an optional number.
fn cell(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| String::from("-"), |value| format!("{value:.digits$}"))
}

/// What a table names besides its numbers.
#[derive(Debug, Clone)]
pub struct Header<'a> {
    /// The model.
    pub model: &'a str,
    /// The task set.
    pub tasks: &'a str,
    /// The version of `lg`.
    pub lg: &'a str,
    /// The price list of the costs, or `None` for the reported costs.
    pub prices: Option<Prices>,
}

/// The adjusted p-values of one comparison.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Adjusted {
    /// The passes.
    pub passes: f64,
    /// The costs.
    pub cost: f64,
}

/// One row of the summary: an arm over each task.
fn summary_row(label: &str, outcomes: &[&Outcome]) -> String {
    let sum = |field: fn(&Outcome) -> u32| outcomes.iter().map(|o| field(o)).sum::<u32>();
    format!(
        "| {label} | {}/{} | {} | {} | {} |",
        sum(|o| o.passes),
        sum(|o| o.runs),
        cell(mean(outcomes.iter().map(|o| o.cost)), 4),
        cell(mean(outcomes.iter().map(|o| o.turns)), 1),
        sum(|o| o.broken),
    )
}

/// The table of the arms named `a` and `b`, as Markdown.
#[must_use]
pub fn table(
    header: &Header<'_>,
    (a, b): (&str, &str),
    comparison: &Comparison,
    q: Adjusted,
) -> String {
    let n = comparison.pairs.len();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Harness ablation: {b} against {a} on {}\n",
        header.model
    );
    let _ = writeln!(
        out,
        "Model `{}`, task set `{}`, `lg` {}. {a} against {b}, paired over {n} tasks. {}\n",
        header.model,
        header.tasks,
        header.lg,
        header.prices.map_or_else(
            || String::from("Each cost is what the harness reported."),
            |p| format!(
                "Each cost is the tokens of the trial at {}/{}/{} USD per million input, \
                 cached and output tokens.",
                p.input, p.cached, p.output
            )
        )
    );
    let _ = writeln!(
        out,
        "| Arm | Runs passed | Mean cost (USD) | Mean turns | Broken runs |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- |");
    let first: Vec<&Outcome> = comparison.pairs.iter().map(|pair| &pair.1).collect();
    let second: Vec<&Outcome> = comparison.pairs.iter().map(|pair| &pair.2).collect();
    let _ = writeln!(out, "{}", summary_row(a, &first));
    let _ = writeln!(out, "{}\n", summary_row(b, &second));
    let _ = writeln!(
        out,
        "Passes: {} tasks pass more often under {a}, {} under {b}. Exact paired p = {:.4}, \
         Benjamini-Hochberg q = {:.4}.\n",
        comparison.better_a, comparison.better_b, comparison.p, q.passes
    );
    let _ = writeln!(
        out,
        "Cost: the typical task costs {} times as much under {b} as under {a}. Exact \
         signed-rank p = {:.4}, q = {:.4}.\n",
        cell(comparison.cost_ratio, 2),
        comparison.cost_p,
        q.cost
    );
    let _ = writeln!(
        out,
        "A broken run counts as failed. A small gap can be noise: only a large gap shows on \
         a small task set.\n"
    );
    let _ = writeln!(
        out,
        "| Task | {a} passed | {b} passed | {a} cost | {b} cost | {a} turns | {b} turns |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- | --- |");
    for (task, a, b) in &comparison.pairs {
        let _ = writeln!(
            out,
            "| {task} | {}/{} | {}/{} | {} | {} | {} | {} |",
            a.passes,
            a.runs,
            b.passes,
            b.runs,
            cell(a.cost, 4),
            cell(b.cost, 4),
            cell(a.turns, 1),
            cell(b.turns, 1),
        );
    }
    out
}

/// The count of the tasks that run: each `--task`, or the task folders up
/// to the limit.
///
/// # Errors
///
/// Fails when the folder does not read, or a `--task` is not in it.
fn task_count(args: &AblationArgs) -> Result<usize> {
    let tasks = &args.tasks;
    if let Some(missing) = args.only.iter().find(|task| !tasks.join(task).is_dir()) {
        bail!("{} has no task `{missing}`", tasks.display());
    }
    if !args.only.is_empty() {
        return Ok(args.only.len());
    }
    let mut count = 0usize;
    for entry in std::fs::read_dir(tasks).with_context(|| format!("reading {}", tasks.display()))? {
        if entry?.file_type()?.is_dir() {
            count += 1;
        }
    }
    Ok(count.min(args.limit as usize))
}

/// The arguments of `harbor run` for `arm`, into the job `job` of `jobs`.
fn harbor_args(args: &AblationArgs, jobs: &Path, job: &str, arm: &Arm) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec!["run".into(), "-p".into(), args.tasks.clone().into()];
    out.extend(["-o".into(), jobs.into(), "--job-name".into(), job.into()]);
    out.extend(["-k".into(), args.samples.to_string().into()]);
    if args.only.is_empty() {
        out.extend(["-l".into(), args.limit.to_string().into()]);
    }
    for task in &args.only {
        out.extend(["-i".into(), task.into()]);
    }
    match (&arm.rival, &args.lg) {
        (Some(rival), _) => out.extend(rival.iter().map(OsString::from)),
        (None, Some(lg)) => {
            let mut binary = OsString::from("binary=");
            binary.push(lg);
            out.extend(["--agent".into(), harbor_agent::IMPORT_PATH.into()]);
            out.extend(["--ak".into(), binary]);
        }
        (None, None) => {}
    }
    out.extend(args.harbor.iter().map(OsString::from));
    out
}

/// Runs `harbor run` on `arm`, into the job `job` of `jobs`.
fn run_harbor(args: &AblationArgs, jobs: &Path, job: &str, arm: &Arm) -> Result<()> {
    let command = sh::cmd("harbor").args(harbor_args(args, jobs, job, arm));
    let command = if arm.rival.is_some() {
        command
    } else {
        let config = toml::to_string(&arm.saved).context("writing a config")?;
        command.env(CONFIG_TEXT_VAR, config)
    };
    let command = if arm.rival.is_none() && args.lg.is_some() {
        command.env("PYTHONPATH", harbor_agent::write(jobs)?)
    } else {
        command
    };
    command.echo().run()
}

/// The version of the workspace, which is the version of `lg`.
fn lg_version() -> String {
    String::from(env!("CARGO_PKG_VERSION"))
}

/// The arms of `args` after the base, in the order of the arguments.
fn arms_of(args: &AblationArgs, base: &toml::Table) -> Result<Vec<Arm>> {
    let arms: Vec<Arm> = args
        .sets
        .iter()
        .map(|text| Arm::set(base, text))
        .chain(args.variants.iter().map(|text| Arm::variant(base, text)))
        .chain(args.rivals.iter().map(|text| Arm::rival(text)))
        .collect::<Result<_>>()?;
    let named: Vec<&str> = arms
        .iter()
        .filter(|arm| arm.named)
        .map(|arm| arm.slug.as_str())
        .collect();
    if let Some(twice) = named
        .iter()
        .enumerate()
        .find_map(|(at, name)| named[..at].contains(name).then_some(name))
    {
        bail!("two arms have the name `{twice}`");
    }
    Ok(arms)
}

/// The pairs of `arms` to compare, by index: the base (0) with each other
/// arm, and the named arms with each other.
fn pairs_of(arms: &[Arm]) -> Vec<(usize, usize)> {
    (0..arms.len())
        .flat_map(|a| (a + 1..arms.len()).map(move |b| (a, b)))
        .filter(|&(a, b)| a == 0 || (arms[a].named && arms[b].named))
        .collect()
}

/// Runs each arm of `arms` that is not free of another config, after the
/// estimate. Returns whether it ran.
fn run_arms(args: &AblationArgs, jobs: &Path, arms: &[Arm]) -> Result<bool> {
    if !MODEL_KEYS
        .iter()
        .any(|key| std::env::var(key).is_ok_and(|value| !value.trim().is_empty()))
    {
        bail!(
            "no model key in the environment: set one of {}",
            MODEL_KEYS.join(", ")
        );
    }
    if let Some(lg) = &args.lg
        && !lg.is_file()
    {
        bail!("{} is not a file", lg.display());
    }
    let named = |index: usize| {
        index
            .checked_sub(1)
            .map_or_else(|| String::from(BASE), job_name)
    };
    for (index, arm) in arms.iter().enumerate() {
        check_job_is_free(jobs, &named(index), &arm.saved)?;
    }
    let tasks = task_count(args)?;
    println!(
        "{} arms x {tasks} tasks x {} runs x ({} input + {} output tokens) at {}/{} USD per \
         million: about {:.2} USD.",
        arms.len(),
        args.samples,
        args.input_tokens,
        args.output_tokens,
        args.price_in,
        args.price_out,
        estimate(args, arms.len(), tasks)
    );
    if !args.yes {
        println!("Nothing ran. Pass --yes to run it.");
        return Ok(false);
    }
    fs::create_dir_all(jobs)?;
    for (index, arm) in arms.iter().enumerate() {
        let job = named(index);
        let text = toml::to_string(&arm.saved).context("writing the config of an arm")?;
        fs::write_string(config_file(jobs, &job), &text)?;
        run_harbor(args, jobs, &job, arm)?;
    }
    Ok(true)
}

/// Runs the command.
///
/// # Errors
///
/// Fails on a bad arm, a missing key, a failed Harbor run or a job folder
/// that does not read.
pub fn run(args: &AblationArgs) -> Result<()> {
    let base_text = std::fs::read_to_string(&args.config)
        .with_context(|| format!("reading {}", args.config.display()))?;
    let base: toml::Table = toml::from_str(&base_text).context("the base config is not TOML")?;
    let mut arms = vec![Arm::base(base.clone())];
    arms.extend(arms_of(args, &base)?);
    let root = crate::repo_root();
    let jobs = args.from.clone().unwrap_or_else(|| {
        root.join("target")
            .join("harness-ablation")
            .join(file_part(&args.model))
    });
    if args.from.is_none() && !run_arms(args, &jobs, &arms)? {
        return Ok(());
    }
    let prices = args.price_cached.map(|cached| Prices {
        input: args.price_in,
        cached,
        output: args.price_out,
    });
    let mut names = vec![String::from(BASE)];
    names.extend(match_jobs(&jobs, &base, &arms[1..])?);
    let outcomes: Vec<BTreeMap<String, Vec<Trial>>> = names
        .iter()
        .map(|job| trials(&jobs.join(job), prices))
        .collect::<Result<_>>()?;
    let pairs = pairs_of(&arms);
    let comparisons: Vec<Comparison> = pairs
        .iter()
        .map(|&(a, b)| compare(&outcomes[a], &outcomes[b]))
        .collect();
    let adjust = |p: fn(&Comparison) -> f64| {
        benjamini_hochberg(&comparisons.iter().map(p).collect::<Vec<_>>())
    };
    let (passes, costs) = (adjust(|c| c.p), adjust(|c| c.cost_p));
    let tasks_name = args.tasks.file_name().map_or_else(
        || args.tasks.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let lg = lg_version();
    let header = Header {
        model: &args.model,
        tasks: &tasks_name,
        lg: &lg,
        prices,
    };
    let out = root.join(TABLES);
    fs::create_dir_all(&out)?;
    for (at, (&(a, b), comparison)) in pairs.iter().zip(&comparisons).enumerate() {
        let (a, b) = (&arms[a], &arms[b]);
        // The table of a variant against the base keeps its short name.
        let against = if a.slug == BASE {
            String::new()
        } else {
            format!("-against-{}", a.slug)
        };
        let path = out.join(format!("{}-{}{against}.md", file_part(&args.model), b.slug));
        let q = Adjusted {
            passes: passes[at],
            cost: costs[at],
        };
        fs::write_string(&path, table(&header, (&a.label, &b.label), comparison, q))?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
