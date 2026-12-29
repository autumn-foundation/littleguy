//! The read of the last messages of the owner, for `cargo xtask profile
//! sql`.
//!
//! The coach reads them for one `coach_repeats` request, and the look for
//! real cases of a skill reads them each night. The request needs the
//! refine loop, so the run starts a second daemon with one on the same
//! files. The other phases keep a daemon with no refine loop. The offline
//! model finds no repeat, so the request makes no other read.

use std::path::Path;

use serde_json::{Value, json};
use smop::prelude::*;

use super::{ask, phase, serve, snapshot};

/// The most messages that the request reads
/// (`littleguy_core::coach::repeats::MAX_READ`).
const MAX_READ: u32 = 150;

/// Sends one `coach_repeats` request, and checks that it read the last
/// messages of `turns` turns.
fn repeats(socket: &Path, turns: u32) -> Result<()> {
    let request = json!({"kind": "coach_repeats", "text": "Be kind."});
    let answer = ask(socket, &request)?;
    let read = answer["read"].as_u64();
    if read != Some(u64::from(turns.min(MAX_READ))) {
        bail!("the coach did not read the last messages of {turns} turns: {answer}");
    }
    Ok(())
}

/// Asks the coach for the repeats once on the history of `turns` turns in
/// `home`, and reports it.
pub(super) fn run(
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    turns: u32,
    report: &mut String,
) -> Result<()> {
    let config = format!("{}{}", crate::profile::DAEMON_CONFIG, super::SKILLS_CONFIG);
    let daemon = serve(lg_bin, home, log, &config)?;
    let socket = home.join("lg.sock");
    // The first request opens the connection of the reads.
    repeats(&socket, turns)?;
    let before: Value = snapshot(&socket)?;
    repeats(&socket, turns)?;
    let after = snapshot(&socket)?;
    daemon.stop()?;
    let title = format!(
        "Read the last messages of the owner for the coach ({} of {turns} turns)",
        turns.min(MAX_READ)
    );
    phase(report, &title, &before, &after)
}
