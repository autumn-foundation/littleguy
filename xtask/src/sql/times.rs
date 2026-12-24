//! The reads of when the owner writes, for `cargo xtask profile sql`: the
//! rhythm, the brief wait and the diary.
//!
//! Every turn of the harness arrives now, so each one is in the window.
//! That is the shape of the default config: the pages read 28 days, and
//! `[runs] keep_days` keeps 30.

use std::path::Path;

use serde_json::{Value, json};
use smop::prelude::*;

use super::{ask, phase, snapshot};

/// The brief of the harness. The brief wait reads the turns only with a
/// `[brief]` section. The slot is a leap day, so no brief runs between
/// two snapshots.
pub(super) const BRIEF_CONFIG: &str = "\n[brief]\nschedule = \"0 7 29 2 *\"\n";

/// The windows, in days. The first is the default of the rhythm and the
/// brief wait. The second reaches past the kept runs, so the answer says
/// whether a purge took turns of it.
const WINDOWS: [u32; 2] = [28, 90];

/// The most days of the diary.
const DIARY_DAYS: u32 = 30;

/// The requests of a window of `days` days.
fn requests(days: u32) -> [Value; 3] {
    [
        json!({"kind": "rhythm", "days": days}),
        json!({"kind": "brief_wait", "days": days}),
        json!({"kind": "diary", "days": days.min(DIARY_DAYS)}),
    ]
}

/// Asks `request`, and fails when the daemon answers another kind.
fn read(socket: &Path, request: &Value) -> Result<Value> {
    let answer = ask(socket, request)?;
    if answer["kind"] != request["kind"] {
        bail!("{request} failed: {answer}");
    }
    Ok(answer)
}

/// Reads each window once, and reports each as one phase.
pub(super) fn run(socket: &Path, report: &mut String) -> Result<()> {
    for days in WINDOWS {
        let before = snapshot(socket)?;
        let mut turns = 0;
        for request in requests(days) {
            let answer = read(socket, &request)?;
            turns = turns.max(answer["rhythm"]["turns"].as_u64().unwrap_or(0));
        }
        let after = snapshot(socket)?;
        let title = format!(
            "Read the rhythm, the brief wait and the diary of {days} days ({turns} turns in the window)"
        );
        phase(report, &title, &before, &after)?;
    }
    Ok(())
}

/// The answer to each request of [`run`], without the time of the read.
pub(super) fn answers(socket: &Path) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    for request in WINDOWS.into_iter().flat_map(requests) {
        let mut answer = read(socket, &request)?;
        if let Some(answer) = answer.as_object_mut() {
            answer.remove("now_ms");
        }
        all.push(answer);
    }
    Ok(all)
}
