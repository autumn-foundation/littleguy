//! One op as an `ATIF` trajectory: the `trajectory.json` of Harbor.
//!
//! An op is one owner message and the whole tool loop that it ran. The
//! Harness Leaderboard reads `trajectory.json` from the logs directory of
//! the agent, and scans it for cheating. So the file holds what the model
//! read and did: the system prompt, the message, each model reply with its
//! tool calls, each result, and the tokens and the cost of each call (ADR
//! `a-trajectory-for-each-op`).
//!
//! - [`export`] reads the engine history of one op from the runtime
//!   database. It needs no writer lock, so it works beside the daemon and
//!   after it is gone.
//! - [`write`] writes the file.
//!
//! The engine records no reasoning text and no tool definitions, so the
//! trajectory has neither.

pub mod build;
mod load;
pub mod model;
#[cfg(feature = "skills")]
mod skill_load;
#[cfg(test)]
pub mod tests;

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;

pub use build::trajectory;
pub use model::Trajectory;
#[cfg(feature = "skills")]
pub use skill_load::skill_load;

/// What the trajectory says about the agent and the run, beside the
/// history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    /// The name of the agent system, `littleguy`.
    pub name: String,
    /// The version of `lg`.
    pub version: String,
    /// The model of the run, such as `openai/gpt-5`. `None` takes the
    /// model id of the first turn in the cost ledger.
    pub model_name: Option<String>,
    /// The reasoning effort of each agent step, such as `high`.
    pub reasoning_effort: Option<String>,
    /// The run that the trajectory belongs to. `None` takes the message id
    /// of the op, else its run id.
    pub session_id: Option<String>,
    /// Custom data of the agent. A value that is not an object goes in
    /// `value`.
    pub extra: Option<Value>,
}

impl Info {
    /// The info of this `lg`, with no model and no run.
    #[must_use]
    pub fn littleguy() -> Self {
        Self {
            name: String::from("littleguy"),
            version: String::from(env!("CARGO_PKG_VERSION")),
            ..Self::default()
        }
    }
}

/// Which op of the agent to export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// The most recent op: its run id comes from the newest state of the
    /// agent, as `<incarnation>:s<segments - 1>`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "lg run exports the op of its message; only the tests take the last op"
        )
    )]
    Last,
    /// The most recent op, when the message with this id started it. The
    /// op signal before the run carries the message id. A message that
    /// opened no run, such as one that met a call that waits or a message
    /// id that ran before, has no op: the last op is an earlier one.
    Message(String),
    /// The op with this run id, `<incarnation>:s<segment>`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "lg run exports the op of its message; only the tests name a run"
        )
    )]
    Run(String),
}

/// The trajectory of `op` of the agent `agent`, `assistant/<owner>`, from
/// the runtime database `db`.
///
/// The read blocks, so call it on a blocking thread in async code.
///
/// # Errors
///
/// Returns an error when the file cannot be read, when the agent has no
/// state that names its last op, when no model turn of the op is in the
/// history, or when the last op is not the op of the message of
/// [`Op::Message`].
pub fn export(db: &Path, agent: &str, op: Op, info: &Info) -> Result<Trajectory> {
    let record = load::record(db, agent, op)?;
    Ok(trajectory(&record, info))
}

/// Writes `trajectory` to `path` as pretty JSON. It creates the parent
/// directory, and writes through a scratch file and a rename, so a reader
/// never sees half a file.
///
/// # Errors
///
/// Returns an error when the directory or the file cannot be written.
pub fn write(path: &Path, trajectory: &Trajectory) -> Result<()> {
    use std::io::Write as _;
    let mut bytes = serde_json::to_vec_pretty(trajectory).context("encoding the trajectory")?;
    bytes.push(b'\n');
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path
        .file_name()
        .with_context(|| format!("{} names no file", path.display()))?;
    let scratch = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut file = std::fs::File::create(&scratch)
        .with_context(|| format!("creating {}", scratch.display()))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("writing {}", scratch.display()))?;
    drop(file);
    std::fs::rename(&scratch, path).with_context(|| format!("saving {}", path.display()))
}
