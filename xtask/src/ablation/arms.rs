//! The arms of an ablation: the base config, its variants and the rival
//! harnesses, and the jobs folder that holds each one.

use std::path::{Path, PathBuf};

use smop::prelude::*;

/// The name of the base config in the jobs folder.
pub const BASE: &str = "base";

/// The key of the saved file that names a rival. No config of `lg` has it,
/// so a rival never matches a config.
const RIVAL: &str = "rival";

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

/// One arm: what runs on each task.
#[derive(Debug, Clone, PartialEq)]
pub struct Arm {
    /// The name in the tables.
    pub label: String,
    /// The part of the file name of its table.
    pub slug: String,
    /// The config of `lg`, or the name and the arguments of a rival. The
    /// jobs folder keeps it, so a later `--from` finds the job.
    pub saved: toml::Table,
    /// The arguments of `harbor run` of a rival. `None` is `lg`.
    pub rival: Option<Vec<String>>,
    /// Whether the owner gave the arm a name. Two such arms are also
    /// compared with each other.
    pub named: bool,
}

impl Arm {
    /// The base config.
    #[must_use]
    pub fn base(config: toml::Table) -> Self {
        Self {
            label: String::from(BASE),
            slug: String::from(BASE),
            saved: config,
            rival: None,
            named: false,
        }
    }

    /// The base config with one key set.
    ///
    /// # Errors
    ///
    /// Fails on a bad key or value, or a variant that changes nothing.
    pub fn set(base: &toml::Table, text: &str) -> Result<Self> {
        let set = variant(text)?;
        Ok(Self {
            label: format!("`{} = {}`", set.key, set.value),
            slug: file_part(&set.key),
            saved: with_variant(base, &set)?,
            rival: None,
            named: false,
        })
    }

    /// A whole config: `NAME=FILE`.
    ///
    /// # Errors
    ///
    /// Fails when the text has no name, the file is not TOML, or the config
    /// is the base.
    pub fn variant(base: &toml::Table, text: &str) -> Result<Self> {
        let (name, config) = named_file(text)?;
        if &config == base {
            bail!("the config of `{name}` is the base config");
        }
        Ok(Self {
            slug: file_part(&name),
            label: name,
            saved: config,
            rival: None,
            named: true,
        })
    }

    /// A rival harness: `NAME=FILE`, where the file holds `args`.
    ///
    /// # Errors
    ///
    /// Fails when the text has no name, or the file has no list of texts
    /// under `args`.
    pub fn rival(text: &str) -> Result<Self> {
        let (name, file) = named_file(text)?;
        let args = file
            .get("args")
            .and_then(toml::Value::as_array)
            .with_context(|| format!("the file of the rival `{name}` has no list `args`"))?
            .iter()
            .map(|arg| arg.as_str().map(str::to_owned))
            .collect::<Option<Vec<String>>>()
            .with_context(|| format!("each of `args` of the rival `{name}` must be a text"))?;
        let mut saved = toml::Table::new();
        saved.insert(RIVAL.to_owned(), toml::Value::String(name.clone()));
        saved.insert(
            String::from("args"),
            toml::Value::Array(args.iter().cloned().map(toml::Value::String).collect()),
        );
        Ok(Self {
            slug: file_part(&name),
            label: name,
            saved,
            rival: Some(args),
            named: true,
        })
    }
}

/// The name and the TOML file of `text`: `NAME=FILE`.
fn named_file(text: &str) -> Result<(String, toml::Table)> {
    let (name, path) = text
        .split_once('=')
        .with_context(|| format!("`{text}` is not NAME=FILE"))?;
    if name.is_empty() || name == BASE || file_part(name) != name {
        bail!("`{name}` is not a name of letters, digits, `.` and `-`, or it is `{BASE}`");
    }
    let content = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
    let table = toml::from_str(&content).with_context(|| format!("{path} is not TOML"))?;
    Ok((name.to_owned(), table))
}

/// The file name of `text`: each character that is not a letter, a digit,
/// `.` or `-` becomes `-`.
pub fn file_part(text: &str) -> String {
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
pub fn job_name(index: usize) -> String {
    format!("variant-{index}")
}

/// The file of the config that the job `job` of `jobs` ran on.
pub fn config_file(jobs: &Path, job: &str) -> PathBuf {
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
pub fn check_job_is_free(jobs: &Path, job: &str, config: &toml::Table) -> Result<()> {
    if jobs.join(job).exists() && saved_config(jobs, job)?.as_ref() != Some(config) {
        bail!(
            "{} holds the trials of another config: move {} away, or read it with --from",
            jobs.join(job).display(),
            jobs.display()
        );
    }
    Ok(())
}

/// The jobs of `jobs` that ran `arms`, in the order of `arms`.
///
/// A job matches by its saved config. Its index is only the place of its
/// argument in the run that made it, and says nothing about this command.
///
/// # Errors
///
/// Fails when the saved base config is not `base`, or an arm has no saved
/// job. A run from before the base config was saved has no `base.toml`:
/// its variants still hold every other key of the base.
pub fn match_jobs(jobs: &Path, base: &toml::Table, arms: &[Arm]) -> Result<Vec<String>> {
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
    arms.iter()
        .map(|arm| {
            saved
                .iter()
                .find(|(_, saved)| saved == &arm.saved)
                .map(|(job, _)| job.clone())
                .with_context(|| format!("no saved job of {} ran {}", jobs.display(), arm.label))
        })
        .collect()
}
