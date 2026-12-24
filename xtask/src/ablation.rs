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
//! - It reads the reward and the trajectory of each trial, pairs the
//!   trials by task, and runs an exact `McNemar` test on each pair of
//!   configs. Benjamini-Hochberg adjusts the p-values over the keys of the
//!   run.
//! - It writes one table per key to `docs/harness-ablations/`.
//!
//! The owner runs it and pays for it. CI never runs it. It refuses to start
//! with no model key in the environment, and it prints the cost estimate
//! and stops until `--yes`. `--from` reads the jobs of an earlier run and
//! runs nothing. It matches each `--set` to the job that ran the same
//! config, so the order and the count of the `--set` arguments are free. It
//! refuses a `--set` with no saved job.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use smop::prelude::*;

/// The environment variables of a model key. One of them must be set.
const MODEL_KEYS: [&str; 3] = ["OPENROUTER_API_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"];

/// The variable that `lg run` reads its config text from.
const CONFIG_TEXT_VAR: &str = "LG_CONFIG_TOML";

/// The folder of the tables, from the root of the repository.
const TABLES: &str = "docs/harness-ablations";

/// The name of the base config in the jobs folder.
const BASE: &str = "base";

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
    #[arg(long = "set", required = true)]
    pub sets: Vec<String>,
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
    /// The input tokens of one task, for the estimate.
    #[arg(long, default_value_t = 500_000)]
    pub input_tokens: u64,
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

/// One variant: a key and its value.
#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    /// The dotted key.
    pub key: String,
    /// The value.
    pub value: toml::Value,
}

/// The variant of `text`: `key=value`, where the value is TOML.
///
/// # Errors
///
/// Fails when the text has no `=`, an empty key, or a value that is not TOML.
pub fn variant(text: &str) -> Result<Variant> {
    let (key, value) = text
        .split_once('=')
        .with_context(|| format!("`{text}` is not key=value"))?;
    let key = key.trim();
    if key.is_empty() || key.split('.').any(str::is_empty) {
        bail!("`{key}` is not a dotted key");
    }
    let parsed: toml::Table = toml::from_str(&format!("v = {}", value.trim()))
        .with_context(|| format!("`{value}` is not a TOML value"))?;
    let value = parsed.get("v").cloned().context("no value")?;
    Ok(Variant {
        key: key.to_owned(),
        value,
    })
}

/// `base` with `variant` set.
///
/// # Errors
///
/// Fails when a part of the key is a value that is not a table, or the
/// variant changes nothing.
pub fn with_variant(base: &toml::Table, variant: &Variant) -> Result<toml::Table> {
    let mut out = base.clone();
    let parts: Vec<&str> = variant.key.split('.').collect();
    let (last, heads) = parts.split_last().context("an empty key")?;
    let mut table = &mut out;
    for head in heads {
        table = table
            .entry((*head).to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .with_context(|| format!("`{head}` of `{}` is not a table", variant.key))?;
    }
    table.insert((*last).to_owned(), variant.value.clone());
    if &out == base {
        bail!(
            "`{}` already is `{}` in the base config",
            variant.key,
            variant.value
        );
    }
    Ok(out)
}

/// The cost estimate of a run, in USD.
#[must_use]
pub fn estimate(args: &AblationArgs, configs: usize, tasks: usize) -> f64 {
    let per_task = float(args.input_tokens)
        .mul_add(args.price_in, float(args.output_tokens) * args.price_out)
        / 1_000_000.0;
    per_task * float(configs) * float(tasks)
}

/// One trial: the outcome of one task under one config.
#[derive(Debug, Clone, PartialEq)]
pub struct Trial {
    /// Whether the verifier passed the task.
    pub passed: bool,
    /// The cost of the trial, when the trajectory says it.
    pub cost: Option<f64>,
    /// The agent steps of the trial, when the trajectory holds them.
    pub turns: Option<u64>,
}

/// The task of a trial folder: its name up to `__`.
fn task_of(folder: &str) -> &str {
    folder.split_once("__").map_or(folder, |(task, _)| task)
}

/// The reward of a trial folder: `verifier/reward.txt`, or the reward of
/// the verifier in `result.json`.
fn reward(trial: &Path) -> Option<f64> {
    if let Ok(text) = std::fs::read_to_string(trial.join("verifier").join("reward.txt"))
        && let Ok(reward) = text.trim().parse::<f64>()
    {
        return Some(reward);
    }
    let text = std::fs::read_to_string(trial.join("result.json")).ok()?;
    let result: Value = serde_json::from_str(&text).ok()?;
    result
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

/// The trials of a Harbor job folder, by task, in task order. A trial
/// with no reward counts as failed: the agent or the verifier broke.
///
/// # Errors
///
/// Fails when the folder does not read.
pub fn trials(job: &Path) -> Result<Vec<(String, Trial)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(job).with_context(|| format!("reading {}", job.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let trajectory = std::fs::read_to_string(path.join("agent").join("trajectory.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let (cost, turns) = trajectory.as_ref().map_or((None, None), metrics);
        out.push((
            task_of(&name).to_owned(),
            Trial {
                passed: reward(&path).is_some_and(|reward| reward >= 1.0),
                cost,
                turns,
            },
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    Ok(out)
}

/// The exact two-sided `McNemar` p-value of `only_a` pairs that pass only
/// under A and `only_b` pairs that pass only under B: a binomial test of
/// the discordant pairs at one half.
#[must_use]
pub fn mcnemar(only_a: u64, only_b: u64) -> f64 {
    let n = only_a + only_b;
    if n == 0 {
        return 1.0;
    }
    let k = only_a.min(only_b);
    // The sum of C(n, i) / 2^n for i in 0..=k. Each term is built in log
    // space: 2^-n underflows to zero for n over 1074, and C(n, i)
    // overflows. The terms rise up to i = n / 2, so the last term is the
    // largest, and the sum factors it out before it leaves log space.
    let mut logs = Vec::with_capacity(usize::try_from(k).unwrap_or(0) + 1);
    let mut log = float(n) * 0.5_f64.ln();
    logs.push(log);
    for i in 0..k {
        log += (float(n - i) / float(i + 1)).ln();
        logs.push(log);
    }
    let top = log;
    let sum: f64 = logs.iter().map(|term| (term - top).exp()).sum();
    (2.0_f64.ln() + top + sum.ln()).exp().min(1.0)
}

/// The Benjamini-Hochberg adjusted values of `p`, in the order of `p`.
#[must_use]
pub fn benjamini_hochberg(p: &[f64]) -> Vec<f64> {
    let m = p.len();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|&a, &b| p[a].total_cmp(&p[b]));
    let mut q = vec![0.0; m];
    let mut running = 1.0_f64;
    for (rank, &at) in order.iter().enumerate().rev() {
        let adjusted = (p[at] * float(m) / float(rank + 1)).min(1.0);
        running = running.min(adjusted);
        q[at] = running;
    }
    q
}

/// One paired comparison of the base and a variant.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// The tasks with a trial under both configs, with each trial.
    pub pairs: Vec<(String, Trial, Trial)>,
    /// The tasks that passed only under the base.
    pub only_base: u64,
    /// The tasks that passed only under the variant.
    pub only_variant: u64,
    /// The exact `McNemar` p-value.
    pub p: f64,
}

/// The comparison of the trials `base` and `variant`, paired by task. A
/// task with a trial under only one config is left out.
#[must_use]
pub fn compare(base: &[(String, Trial)], variant: &[(String, Trial)]) -> Comparison {
    let pairs: Vec<(String, Trial, Trial)> = base
        .iter()
        .filter_map(|(task, a)| {
            variant
                .iter()
                .find(|(other, _)| other == task)
                .map(|(_, b)| (task.clone(), a.clone(), b.clone()))
        })
        .collect();
    let only_base = pairs
        .iter()
        .filter(|(_, a, b)| a.passed && !b.passed)
        .count() as u64;
    let only_variant = pairs
        .iter()
        .filter(|(_, a, b)| !a.passed && b.passed)
        .count() as u64;
    Comparison {
        p: mcnemar(only_base, only_variant),
        pairs,
        only_base,
        only_variant,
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
}

/// The table of one key, as Markdown.
#[must_use]
pub fn table(header: &Header<'_>, variant: &Variant, comparison: &Comparison, q: f64) -> String {
    let n = comparison.pairs.len();
    let side = |pick: fn(&(String, Trial, Trial)) -> &Trial| {
        let passed = comparison
            .pairs
            .iter()
            .filter(|pair| pick(pair).passed)
            .count();
        let cost = mean(comparison.pairs.iter().map(|pair| pick(pair).cost));
        let turns = mean(
            comparison
                .pairs
                .iter()
                .map(|pair| pick(pair).turns.map(float)),
        );
        (passed, cost, turns)
    };
    let (a_pass, a_cost, a_turns) = side(|pair| &pair.1);
    let (b_pass, b_cost, b_turns) = side(|pair| &pair.2);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Harness ablation: `{}` on {}\n",
        variant.key, header.model
    );
    let _ = writeln!(
        out,
        "Model `{}`, task set `{}`, `lg` {}. Base against `{} = {}`, paired over {n} tasks. \
         One run per task, as in arXiv 2609.20804, so a small gap can be noise.\n",
        header.model, header.tasks, header.lg, variant.key, variant.value
    );
    let _ = writeln!(out, "| Config | Passed | Mean cost (USD) | Mean turns |");
    let _ = writeln!(out, "| --- | --- | --- | --- |");
    let _ = writeln!(
        out,
        "| base | {a_pass}/{n} | {} | {} |",
        cell(a_cost, 4),
        cell(a_turns, 1)
    );
    let _ = writeln!(
        out,
        "| `{} = {}` | {b_pass}/{n} | {} | {} |\n",
        variant.key,
        variant.value,
        cell(b_cost, 4),
        cell(b_turns, 1)
    );
    let _ = writeln!(
        out,
        "Exact McNemar: {} tasks pass only under the base, {} only under the variant, \
         p = {:.4}. Benjamini-Hochberg over the keys of this run: q = {q:.4}.\n",
        comparison.only_base, comparison.only_variant, comparison.p
    );
    let _ = writeln!(
        out,
        "| Task | Base | Variant | Base cost | Variant cost | Base turns | Variant turns |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- | --- |");
    let mark = |passed: bool| if passed { "pass" } else { "fail" };
    for (task, a, b) in &comparison.pairs {
        let _ = writeln!(
            out,
            "| {task} | {} | {} | {} | {} | {} | {} |",
            mark(a.passed),
            mark(b.passed),
            cell(a.cost, 4),
            cell(b.cost, 4),
            a.turns.map_or_else(|| String::from("-"), |t| t.to_string()),
            b.turns.map_or_else(|| String::from("-"), |t| t.to_string()),
        );
    }
    out
}

/// The file name of `text`: each character that is not a letter, a digit,
/// `.` or `-` becomes `-`.
fn file_part(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// The name of the job of variant `index`.
fn job_name(index: usize) -> String {
    format!("variant-{index}")
}

/// The file of the config that the job `job` of `jobs` ran on.
fn config_file(jobs: &Path, job: &str) -> PathBuf {
    jobs.join(format!("{job}.toml"))
}

/// The config that the job `job` of `jobs` ran on, or `None` when the run
/// saved none.
fn saved_config(jobs: &Path, job: &str) -> Result<Option<toml::Table>> {
    let path = config_file(jobs, job);
    if !path.exists() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text)
        .map(Some)
        .with_context(|| format!("{} is not TOML", path.display()))
}

/// Refuses a job folder that holds the trials of another config.
///
/// The config goes to Harbor in the environment, so Harbor cannot see that
/// it changed. The saved config must name the config of the trials, or a
/// later `--from` puts them under the wrong label.
///
/// # Errors
///
/// Fails when the job exists and its saved config is not `config`.
fn check_job_is_free(jobs: &Path, job: &str, config: &toml::Table) -> Result<()> {
    if jobs.join(job).exists() && saved_config(jobs, job)?.as_ref() != Some(config) {
        bail!(
            "{} holds the trials of another config: move {} away, or read it with --from",
            jobs.join(job).display(),
            jobs.display()
        );
    }
    Ok(())
}

/// The jobs of `jobs` that ran on `configs`, in the order of `configs`.
///
/// A job matches by its saved config. Its index is only the place of its
/// `--set` in the run that made it, and says nothing about this command.
///
/// # Errors
///
/// Fails when the saved base config is not `base`, or a variant has no
/// saved job. A run from before the base config was saved has no
/// `base.toml`: its variants still hold every other key of the base.
fn match_jobs(
    jobs: &Path,
    base: &toml::Table,
    variants: &[Variant],
    configs: &[toml::Table],
) -> Result<Vec<String>> {
    if saved_config(jobs, BASE)?.is_some_and(|saved| &saved != base) {
        bail!(
            "the base config is not the one of the run: see {}",
            config_file(jobs, BASE).display()
        );
    }
    let mut indexes = Vec::new();
    for entry in std::fs::read_dir(jobs).with_context(|| format!("reading {}", jobs.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let index = name
            .strip_prefix("variant-")
            .and_then(|rest| rest.strip_suffix(".toml"))
            .and_then(|index| index.parse::<usize>().ok());
        indexes.extend(index);
    }
    indexes.sort_unstable();
    let mut saved = Vec::new();
    for job in indexes.into_iter().map(job_name) {
        // A run that stopped early leaves a config with no job.
        if jobs.join(&job).is_dir()
            && let Some(config) = saved_config(jobs, &job)?
        {
            saved.push((job, config));
        }
    }
    variants
        .iter()
        .zip(configs)
        .map(|(variant, config)| {
            saved
                .iter()
                .find(|(_, saved)| saved == config)
                .map(|(job, _)| job.clone())
                .with_context(|| {
                    format!(
                        "no saved job of {} ran the base config with `{} = {}`",
                        jobs.display(),
                        variant.key,
                        variant.value
                    )
                })
        })
        .collect()
}

/// The count of task folders of `tasks`, up to `limit`.
fn task_count(tasks: &Path, limit: u32) -> Result<usize> {
    let mut count = 0usize;
    for entry in std::fs::read_dir(tasks).with_context(|| format!("reading {}", tasks.display()))? {
        if entry?.file_type()?.is_dir() {
            count += 1;
        }
    }
    Ok(count.min(limit as usize))
}

/// Runs `harbor run` on the config text `config`, into the job `job` of
/// `jobs`.
fn run_harbor(args: &AblationArgs, jobs: &Path, job: &str, config: &str) -> Result<()> {
    sh::cmd("harbor")
        .arg("run")
        .arg("-p")
        .arg(&args.tasks)
        .arg("-o")
        .arg(jobs)
        .args(["--job-name", job, "-l", &args.limit.to_string()])
        .args(&args.harbor)
        .env(CONFIG_TEXT_VAR, config)
        .echo()
        .run()
}

/// The version of the workspace, which is the version of `lg`.
fn lg_version() -> String {
    String::from(env!("CARGO_PKG_VERSION"))
}

/// Runs the command.
///
/// # Errors
///
/// Fails on a bad variant, a missing key, a failed Harbor run or a job
/// folder that does not read.
pub fn run(args: &AblationArgs) -> Result<()> {
    let base_text = std::fs::read_to_string(&args.config)
        .with_context(|| format!("reading {}", args.config.display()))?;
    let base: toml::Table = toml::from_str(&base_text).context("the base config is not TOML")?;
    let variants: Vec<Variant> = args
        .sets
        .iter()
        .map(|text| variant(text))
        .collect::<Result<_>>()?;
    let configs: Vec<toml::Table> = variants
        .iter()
        .map(|variant| with_variant(&base, variant))
        .collect::<Result<_>>()?;
    let root = crate::repo_root();
    let jobs = args.from.clone().unwrap_or_else(|| {
        root.join("target")
            .join("harness-ablation")
            .join(file_part(&args.model))
    });
    if args.from.is_none() {
        if !MODEL_KEYS
            .iter()
            .any(|key| std::env::var(key).is_ok_and(|value| !value.trim().is_empty()))
        {
            bail!(
                "no model key in the environment: set one of {}",
                MODEL_KEYS.join(", ")
            );
        }
        check_job_is_free(&jobs, BASE, &base)?;
        for (index, config) in configs.iter().enumerate() {
            check_job_is_free(&jobs, &job_name(index), config)?;
        }
        let tasks = task_count(&args.tasks, args.limit)?;
        let usd = estimate(args, configs.len() + 1, tasks);
        println!(
            "{} configs x {tasks} tasks x ({} input + {} output tokens) at {}/{} USD per \
             million: about {usd:.2} USD.",
            configs.len() + 1,
            args.input_tokens,
            args.output_tokens,
            args.price_in,
            args.price_out
        );
        if !args.yes {
            println!("Nothing ran. Pass --yes to run it.");
            return Ok(());
        }
        fs::create_dir_all(&jobs)?;
        fs::write_string(config_file(&jobs, BASE), &base_text)?;
        run_harbor(args, &jobs, BASE, &base_text)?;
        for (index, config) in configs.iter().enumerate() {
            let text = toml::to_string(config).context("writing a variant config")?;
            fs::write_string(config_file(&jobs, &job_name(index)), &text)?;
            run_harbor(args, &jobs, &job_name(index), &text)?;
        }
    }
    let matched = match_jobs(&jobs, &base, &variants, &configs)?;
    let base_trials = trials(&jobs.join(BASE))?;
    let comparisons: Vec<Comparison> = matched
        .iter()
        .map(|job| trials(&jobs.join(job)).map(|t| compare(&base_trials, &t)))
        .collect::<Result<_>>()?;
    let q = benjamini_hochberg(&comparisons.iter().map(|c| c.p).collect::<Vec<_>>());
    let tasks_name = args.tasks.file_name().map_or_else(
        || args.tasks.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let lg = lg_version();
    let header = Header {
        model: &args.model,
        tasks: &tasks_name,
        lg: &lg,
    };
    let out = root.join(TABLES);
    fs::create_dir_all(&out)?;
    for ((variant, comparison), q) in variants.iter().zip(&comparisons).zip(q) {
        let path = out.join(format!(
            "{}-{}.md",
            file_part(&args.model),
            file_part(&variant.key)
        ));
        fs::write_string(&path, table(&header, variant, comparison, q))?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn trial(passed: bool) -> Trial {
        Trial {
            passed,
            cost: Some(0.5),
            turns: Some(3),
        }
    }

    #[test]
    fn a_variant_reads_a_dotted_key_and_a_toml_value() {
        let set = variant("plan.enabled=false").unwrap();
        assert_eq!(set.key, "plan.enabled");
        assert_eq!(set.value, toml::Value::Boolean(false));
        let text = variant("projects.tools = \"shell\"").unwrap();
        assert_eq!(text.value, toml::Value::String(String::from("shell")));
        assert!(variant("plan.enabled").is_err());
        assert!(variant("plan..enabled=true").is_err());
        assert!(variant("plan.enabled=not toml").is_err());
    }

    #[test]
    fn a_variant_changes_one_key_of_the_base() {
        let base: toml::Table = toml::from_str("owner = \"lg\"\n[plan]\nops = \"all\"\n").unwrap();
        let off = with_variant(&base, &variant("plan.enabled=false").unwrap()).unwrap();
        assert_eq!(off["plan"]["enabled"], toml::Value::Boolean(false));
        assert_eq!(off["plan"]["ops"], base["plan"]["ops"]);
        assert_eq!(off["owner"], base["owner"]);
        // A missing table is made.
        let window = with_variant(&base, &variant("model.window=32000").unwrap()).unwrap();
        assert_eq!(window["model"]["window"], toml::Value::Integer(32_000));
        // A variant that changes nothing is refused: it would test nothing.
        assert!(with_variant(&base, &variant("plan.ops=\"all\"").unwrap()).is_err());
        // A key through a value that is not a table is refused.
        assert!(with_variant(&base, &variant("owner.name=1").unwrap()).is_err());
    }

    #[test]
    fn mcnemar_is_the_exact_binomial_test_of_the_discordant_pairs() {
        assert!((mcnemar(0, 0) - 1.0).abs() < 1e-12);
        // Two discordant pairs both one way: 2 * (1/4) = 0.5.
        assert!((mcnemar(2, 0) - 0.5).abs() < 1e-12);
        // Ten one way and none the other: 2 / 1024.
        assert!((mcnemar(0, 10) - 2.0 / 1024.0).abs() < 1e-12);
        // 1 against 9 of 10: 2 * (1 + 10) / 1024.
        assert!((mcnemar(1, 9) - 22.0 / 1024.0).abs() < 1e-12);
        // A balanced split is capped at 1.
        assert!((mcnemar(5, 5) - 1.0).abs() < 1e-12);
        assert_eq!(mcnemar(3, 7), mcnemar(7, 3));
        // A large count stays finite.
        assert!(mcnemar(400, 600).is_finite());
        // A balanced split past the range of 2^-n is still 1, not 0.
        assert!((mcnemar(600, 600) - 1.0).abs() < 1e-12);
        assert!((mcnemar(5_000, 5_000) - 1.0).abs() < 1e-12);
        // A split one step off balance stays near 1.
        assert!(mcnemar(600, 601) > 0.9);
        // A lopsided large split is tiny but not zero by underflow alone.
        let lopsided = mcnemar(700, 500);
        assert!(lopsided > 0.0 && lopsided < 1e-6);
    }

    #[test]
    fn benjamini_hochberg_adjusts_in_the_input_order() {
        let q = benjamini_hochberg(&[0.04, 0.01, 0.03]);
        // Sorted: 0.01 * 3/1, 0.03 * 3/2, 0.04 * 3/3, made monotone.
        let want = [0.04, 0.03, 0.04];
        for (got, want) in q.iter().zip(want) {
            assert!((got - want).abs() < 1e-12, "{q:?}");
        }
        assert_eq!(benjamini_hochberg(&[]), Vec::<f64>::new());
        assert!((benjamini_hochberg(&[0.9])[0] - 0.9).abs() < 1e-12);
    }

    #[test]
    fn the_metrics_count_the_agent_steps_and_read_the_cost() {
        let trajectory = json!({
            "steps": [
                {"source": "system"},
                {"source": "user"},
                {"source": "agent"},
                {"source": "agent"},
            ],
            "final_metrics": {"total_cost_usd": 0.25},
        });
        assert_eq!(metrics(&trajectory), (Some(0.25), Some(2)));
        assert_eq!(metrics(&json!({})), (None, None));
    }

    #[test]
    fn the_trials_of_a_job_pair_by_task() {
        let job = tempfile_dir();
        let write = |trial: &str, reward: Option<&str>, result: Option<Value>| {
            let dir = job.join(trial);
            std::fs::create_dir_all(dir.join("verifier")).unwrap();
            std::fs::create_dir_all(dir.join("agent")).unwrap();
            if let Some(reward) = reward {
                std::fs::write(dir.join("verifier").join("reward.txt"), reward).unwrap();
            }
            if let Some(result) = result {
                std::fs::write(dir.join("result.json"), result.to_string()).unwrap();
            }
            std::fs::write(
                dir.join("agent").join("trajectory.json"),
                json!({"steps": [{"source": "agent"}], "final_metrics": {"total_cost_usd": 0.1}})
                    .to_string(),
            )
            .unwrap();
        };
        write("fix-parser__abc", Some("1\n"), None);
        write("add-cli__def", Some("0"), None);
        write(
            "lint__ghi",
            None,
            Some(json!({"verifier_result": {"rewards": {"reward": 1.0}}})),
        );
        write("broken__jkl", None, None);
        let found = trials(&job).unwrap();
        let names: Vec<&str> = found.iter().map(|(task, _)| task.as_str()).collect();
        assert_eq!(names, ["add-cli", "broken", "fix-parser", "lint"]);
        let passed: Vec<bool> = found.iter().map(|(_, trial)| trial.passed).collect();
        assert_eq!(passed, [false, false, true, true]);
        assert_eq!(found[2].1.cost, Some(0.1));
        assert_eq!(found[2].1.turns, Some(1));
        std::fs::remove_dir_all(&job).unwrap();
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "xtask-ablation-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const BASE_TEXT: &str = "owner = \"lg\"\n[plan]\nenabled = true\n";

    /// The jobs folder of a run of `sets` on `BASE_TEXT`.
    fn saved_run(sets: &[&str]) -> PathBuf {
        let jobs = tempfile_dir();
        std::fs::create_dir_all(jobs.join(BASE)).unwrap();
        std::fs::write(config_file(&jobs, BASE), BASE_TEXT).unwrap();
        for (index, set) in sets.iter().enumerate() {
            let config = with_variant(&toml::from_str(BASE_TEXT).unwrap(), &variant(set).unwrap());
            let text = toml::to_string(&config.unwrap()).unwrap();
            std::fs::create_dir_all(jobs.join(job_name(index))).unwrap();
            std::fs::write(config_file(&jobs, &job_name(index)), text).unwrap();
        }
        jobs
    }

    /// The jobs of `sets` on the base config `base`.
    fn matched(jobs: &Path, base: &str, sets: &[&str]) -> Result<Vec<String>> {
        let base: toml::Table = toml::from_str(base)?;
        let variants: Vec<Variant> = sets.iter().map(|set| variant(set)).collect::<Result<_>>()?;
        let configs: Vec<toml::Table> = variants
            .iter()
            .map(|variant| with_variant(&base, variant))
            .collect::<Result<_>>()?;
        match_jobs(jobs, &base, &variants, &configs)
    }

    #[test]
    fn a_saved_job_matches_its_config_and_not_its_index() {
        let (plan, window, tools) = (
            "plan.enabled=false",
            "model.window=32000",
            "projects.tools=\"shell\"",
        );
        let jobs = saved_run(&[plan, window, tools]);
        assert_eq!(
            matched(&jobs, BASE_TEXT, &[plan, window, tools]).unwrap(),
            ["variant-0", "variant-1", "variant-2"]
        );
        // Another order.
        assert_eq!(
            matched(&jobs, BASE_TEXT, &[tools, plan, window]).unwrap(),
            ["variant-2", "variant-0", "variant-1"]
        );
        // Only a later variant.
        assert_eq!(matched(&jobs, BASE_TEXT, &[window]).unwrap(), ["variant-1"]);
        std::fs::remove_dir_all(&jobs).unwrap();
    }

    #[test]
    fn a_variant_with_no_saved_job_is_refused() {
        let jobs = saved_run(&["plan.enabled=false", "model.window=32000"]);
        // The same key with another value is another variant.
        let error = matched(&jobs, BASE_TEXT, &["model.window=64000"]).unwrap_err();
        assert!(
            error.to_string().contains("`model.window = 64000`"),
            "{error}"
        );
        // A run that stopped early saved the config and no job.
        std::fs::remove_dir_all(jobs.join("variant-1")).unwrap();
        assert!(matched(&jobs, BASE_TEXT, &["model.window=32000"]).is_err());
        std::fs::remove_dir_all(&jobs).unwrap();
    }

    #[test]
    fn a_changed_base_config_is_refused() {
        let jobs = saved_run(&["plan.enabled=false"]);
        // The variant config is the same, so only the saved base can tell.
        let changed = "owner = \"lg\"\n[plan]\n";
        let error = matched(&jobs, changed, &["plan.enabled=false"]).unwrap_err();
        assert!(error.to_string().contains("base config"), "{error}");
        // A run from before the base config was saved still reads.
        std::fs::remove_file(config_file(&jobs, BASE)).unwrap();
        assert!(matched(&jobs, BASE_TEXT, &["plan.enabled=false"]).is_ok());
        std::fs::remove_dir_all(&jobs).unwrap();
    }

    #[test]
    fn a_run_does_not_reuse_the_job_of_another_config() {
        let jobs = saved_run(&["plan.enabled=false"]);
        let base: toml::Table = toml::from_str(BASE_TEXT).unwrap();
        let same = with_variant(&base, &variant("plan.enabled=false").unwrap()).unwrap();
        let other = with_variant(&base, &variant("model.window=32000").unwrap()).unwrap();
        assert!(check_job_is_free(&jobs, BASE, &base).is_ok());
        assert!(check_job_is_free(&jobs, "variant-0", &same).is_ok());
        assert!(check_job_is_free(&jobs, "variant-0", &other).is_err());
        assert!(check_job_is_free(&jobs, "variant-1", &other).is_ok());
        std::fs::remove_dir_all(&jobs).unwrap();
    }

    #[test]
    fn a_comparison_pairs_only_tasks_of_both_configs() {
        let base = vec![
            (String::from("a"), trial(true)),
            (String::from("b"), trial(true)),
            (String::from("c"), trial(false)),
            (String::from("only-base"), trial(true)),
        ];
        let variant = vec![
            (String::from("a"), trial(true)),
            (String::from("b"), trial(false)),
            (String::from("c"), trial(true)),
            (String::from("only-variant"), trial(true)),
        ];
        let compared = compare(&base, &variant);
        assert_eq!(compared.pairs.len(), 3);
        assert_eq!((compared.only_base, compared.only_variant), (1, 1));
        assert!((compared.p - 1.0).abs() < 1e-12);
    }

    #[test]
    fn the_table_names_its_model_task_set_and_version() {
        let compared = compare(
            &[(String::from("a"), trial(true))],
            &[(String::from("a"), trial(false))],
        );
        let header = Header {
            model: "nemotron-3-30b",
            tasks: "light-20",
            lg: "0.1.0",
        };
        let set = variant("plan.enabled=false").unwrap();
        let text = table(&header, &set, &compared, 1.0);
        assert!(text.contains("nemotron-3-30b"));
        assert!(text.contains("light-20"));
        assert!(text.contains("`lg` 0.1.0"));
        assert!(text.contains("| base | 1/1 | 0.5000 | 3.0 |"));
        assert!(text.contains("| a | pass | fail |"));
        assert_eq!(text, table(&header, &set, &compared, 1.0), "deterministic");
    }

    #[test]
    fn the_estimate_counts_each_config_and_task() {
        let args = AblationArgs {
            tasks: PathBuf::from("tasks"),
            config: PathBuf::from("lg.toml"),
            sets: vec![String::from("plan.enabled=false")],
            model: String::from("m"),
            limit: 20,
            price_in: 1.0,
            price_out: 10.0,
            input_tokens: 1_000_000,
            output_tokens: 100_000,
            yes: false,
            from: None,
            harbor: Vec::new(),
        };
        // (1 + 1) USD per task, two configs, 20 tasks.
        assert!((estimate(&args, 2, 20) - 80.0).abs() < 1e-9);
    }

    #[test]
    fn a_file_part_keeps_only_safe_characters() {
        assert_eq!(file_part("openai/gpt-5.5"), "openai-gpt-5.5");
        assert_eq!(file_part("plan.enabled"), "plan.enabled");
    }
}
