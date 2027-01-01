//! The risk of a change: one run of `eg risk` (egregore) on the pushed
//! range (ADR `fresh-eyes-before-a-pr`).
//!
//! `eg risk` reads git objects only. It needs no index, no daemon and no
//! checkout, so it runs beside `lg` against the git folder of the project,
//! also when the work tree is on a project Sprite. The run gets no key of
//! the house: its environment is empty but for the path.
//!
//! The risk is a lead for a reviewer and never holds a PR back. A missing,
//! slow or hungry `eg` gives [`Risk::Unmeasured`] with the reason, and the
//! PR says so.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

/// The longest that one run takes. The tool call of the engine ends after
/// ten minutes.
pub const TIMEOUT: Duration = Duration::from_secs(300);

/// The least memory in KiB that the machine keeps while `eg` runs. A scan
/// of a very large repository can take all of it, and the machine of the
/// agent would then restart.
const MEMORY_FLOOR_KIB: u64 = 1024 * 1024;

/// The time between two looks at the free memory.
const LOOK: Duration = Duration::from_millis(500);

/// The most bytes of the answer that this module reads.
const MAX_ANSWER: u64 = 16 * 1024 * 1024;

/// The most rows of each list that a review keeps.
const MAX_ROWS: usize = 10;

/// One run of `eg risk` at a time, whatever the conversations ask for. Each
/// run scans a whole repository in memory.
static ONE_RUN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// What `eg risk` says of a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// The result.
    Measured(Box<Measured>),
    /// Why there is none.
    Unmeasured(String),
}

/// A row of a list, with its place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// What it says.
    pub what: String,
    /// The path and the line, when the row has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// A list that can be cut.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rows {
    /// The first rows.
    pub rows: Vec<Place>,
    /// The count of all rows.
    pub total: u64,
}

/// The parts of the answer of `eg risk` that a reviewer needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    /// `high`, `unknown`, `elevated` or `low`.
    pub level: String,
    /// The share of past changes that were smaller, in percent.
    pub score: Option<u64>,
    /// How many past changes the score compares with.
    pub past: Option<u64>,
    /// The files that changed.
    pub files: u64,
    /// The production lines added.
    pub production: u64,
    /// The test lines added.
    pub tests: u64,
    /// The other lines added.
    pub other: u64,
    /// Why to look closer, the matched rules of the repository included.
    pub reasons: Rows,
    /// The tests that reach the changed functions.
    pub run: Rows,
    /// The files that usually change with these, and did not.
    pub missing: Rows,
    /// The inputs that `eg` lacked.
    pub unknowns: Rows,
}

/// The text of `value`, whatever its type.
fn words(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// `path:line` of a row.
fn at(row: &Value) -> Option<String> {
    let path = row["path"].as_str()?;
    Some(
        row["line"]
            .as_u64()
            .map_or_else(|| path.to_owned(), |line| format!("{path}:{line}")),
    )
}

/// The first text of `row` under `keys`, or the row as JSON.
fn first(row: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| row[*key].as_str())
        .map_or_else(|| words(row), str::to_owned)
}

/// A list of the answer: an array, or an object with `rows` and `total`.
fn rows(list: &Value, keys: &[&str]) -> Rows {
    let all = list["rows"]
        .as_array()
        .or_else(|| list.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    Rows {
        rows: all
            .iter()
            .take(MAX_ROWS)
            .map(|row| Place {
                what: first(row, keys),
                at: at(row),
            })
            .collect(),
        total: list["total"].as_u64().unwrap_or(all.len() as u64),
    }
}

/// Reads the answer of `eg risk --format json`.
///
/// # Errors
///
/// Returns why it holds no result.
fn read(answer: &[u8]) -> Result<Measured, String> {
    let doc: Value =
        serde_json::from_slice(answer).map_err(|_| String::from("eg gave no JSON answer"))?;
    if let Some(message) = doc["error"]["message"].as_str() {
        return Err(format!("eg refused: {message}"));
    }
    let found = &doc["result"];
    let level = found["level"]
        .as_str()
        .ok_or_else(|| String::from("the answer of eg has no level"))?;
    let count = |key: &str| found["size"][key].as_u64().unwrap_or(0);
    let mut reasons = rows(&found["reasons"], &["detail", "code"]);
    // A rule that the repository wrote for itself comes first.
    let rules = rows(&found["rules_matched"], &["name"]);
    reasons.total += rules.total;
    reasons.rows.splice(
        0..0,
        rules.rows.into_iter().map(|rule| Place {
            what: format!("matches the rule {}", rule.what),
            at: rule.at,
        }),
    );
    reasons.rows.truncate(MAX_ROWS);
    Ok(Measured {
        level: level.to_owned(),
        score: found["score"].as_u64(),
        past: found["history"]["changes"].as_u64(),
        files: count("files_changed"),
        production: count("production_lines_added"),
        tests: count("test_lines_added"),
        other: count("other_lines_added"),
        reasons,
        run: rows(&found["tests_to_run"], &["name"]),
        missing: rows(&found["usually_changed_together"], &["path"]),
        unknowns: rows(&found["unknowns"], &["detail", "code"]),
    })
}

/// Where `eg` is: beside the binary of `lg`, or on the PATH.
#[must_use]
pub fn find_eg() -> Option<PathBuf> {
    let name = format!("eg{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let path = std::env::var_os("PATH").unwrap_or_default();
    beside
        .into_iter()
        .chain(std::env::split_paths(&path))
        .map(|dir| dir.join(&name))
        .find(|file| file.is_file())
}

/// A repository at `head` that borrows the objects of another git folder,
/// removed when it is dropped.
///
/// `eg` takes a repository by its folder. The git folder of a project names
/// a work tree elsewhere in its config, and that folder can be empty. This
/// one has a config of its own, so nothing in the other can start a program.
struct Borrowed(PathBuf);

impl Borrowed {
    fn new(meta_dir: &Path, head: &str) -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lg-risk-{}-{n}", std::process::id()));
        let borrowed = Self(dir);
        let git = borrowed.0.join(".git");
        std::fs::create_dir_all(git.join("objects/info"))?;
        std::fs::create_dir_all(git.join("refs"))?;
        std::fs::write(git.join("HEAD"), format!("{head}\n"))?;
        std::fs::write(
            git.join("config"),
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
        )?;
        std::fs::write(
            git.join("objects/info/alternates"),
            format!("{}\n", meta_dir.join("objects").display()),
        )?;
        // The history of a shallow clone ends where this file says.
        match std::fs::copy(meta_dir.join("shallow"), git.join("shallow")) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(borrowed),
        }
    }
}

impl Drop for Borrowed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The memory that the machine can still give, in KiB, from the text of
/// `/proc/meminfo`.
fn available_kib(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Ends when the free memory of the machine falls below `floor`. A machine
/// with no `/proc/meminfo` never ends it.
async fn memory_low(floor: u64) {
    loop {
        tokio::time::sleep(LOOK).await;
        let free = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .as_deref()
            .and_then(available_kib);
        if free.is_some_and(|free| free < floor) {
            return;
        }
    }
}

/// The command of `eg`, at the lowest priority where the system has `nice`,
/// so the turn of a person stays quick.
fn command(eg: &Path) -> Command {
    let nice = Path::new("/usr/bin/nice");
    if nice.is_file() {
        let mut command = Command::new(nice);
        command.args(["-n", "19"]).arg(eg);
        command
    } else {
        Command::new(eg)
    }
}

/// Runs `eg risk` on `fork..head` in the git folder `meta_dir`.
pub async fn measure(eg: Option<&Path>, meta_dir: &Path, fork: &str, head: &str) -> Risk {
    let Some(eg) = eg else {
        return Risk::Unmeasured(String::from("eg is not installed beside lg"));
    };
    match run(eg, meta_dir, fork, head, TIMEOUT, MEMORY_FLOOR_KIB).await {
        Ok(found) => Risk::Measured(Box::new(found)),
        Err(why) => Risk::Unmeasured(why),
    }
}

async fn run(
    eg: &Path,
    meta_dir: &Path,
    fork: &str,
    head: &str,
    limit: Duration,
    floor: u64,
) -> Result<Measured, String> {
    // The wait for another run counts, so the tool call always ends in time.
    let work = async {
        let _turn = ONE_RUN.acquire().await.map_err(|e| e.to_string())?;
        let at = Borrowed::new(meta_dir, head).map_err(|e| format!("no folder for eg: {e}"))?;
        let mut child = command(eg)
            .args(["risk", "--range", &format!("{fork}..{head}")])
            .args(["--format", "json"])
            .current_dir(&at.0)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &at.0)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("eg did not start: {e}"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| String::from("eg has no output"))?
            .take(MAX_ANSWER);
        let mut answer = Vec::new();
        tokio::select! {
            read = stdout.read_to_end(&mut answer) => {
                read.map_err(|e| format!("eg did not answer: {e}"))?;
            }
            () = memory_low(floor) => {
                return Err(String::from(
                    "the repository needs more memory to scan than this machine has free",
                ));
            }
        }
        // A refusal is JSON too, with another exit code.
        read(&answer)
    };
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| format!("eg took longer than {} seconds", limit.as_secs()))?
}

#[cfg(test)]
mod tests;
