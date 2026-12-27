//! `cargo xtask profile sql --scripts`: the SQL work of the scripts listing.
//!
//! The run fills `memory.db` and the scripts folder with a library of kept
//! scripts, their drafts, their vets and the run log
//! (`littleguy-stores/examples/scripts_fixture.rs`). Then it starts a real
//! `lg serve`, and asks for what one view of a goals, skills, patches or
//! scripts tab asks for: the plans, the skills, the patches and the
//! scripts. The skills listing reads the scripts listing too, for the
//! chains, so one view reads it twice.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use smop::prelude::*;

use super::{SqlArgs, ask, phase, serve, snapshot};

/// The config lines of the run: the scripts and the sandbox that they need.
/// No script runs, so the backend only has to start.
pub(super) const CONFIG: &str = "\n[sandbox]\nbackend = \"process\"\n\n[scripts]\n";

/// The requests of one view of a tab, in the order of `Counts::of` in
/// `crates/littleguy/src/web/pages.rs`.
const VIEW: [&str; 4] = ["plans", "skills", "patches", "scripts"];

/// Fills `memory.db` and the scripts folder of `home` with `scripts` kept
/// scripts, through the public calls of the store.
pub(super) fn seed(root: &Path, home: &Path, scripts: u32) -> Result<()> {
    sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--features",
            "scripts,skills",
            "--example",
            "scripts_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg(home.join("scripts"))
        .arg(scripts.to_string())
        .dir(root)
        .echo()
        .run()?;
    Ok(())
}

/// Waits until the daemon vetted each draft and each add of the fixture, so
/// no vet runs beside a measured read, and each script and draft shows one.
pub(super) fn vetted(socket: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let answer = ask(socket, &serde_json::json!({"kind": "scripts"}))?;
        let (Some(scripts), Some(drafts)) =
            (answer["scripts"].as_array(), answer["drafts"].as_array())
        else {
            bail!("the scripts listing failed: {answer}");
        };
        let missing = scripts
            .iter()
            .chain(drafts)
            .filter(|item| !item["vet"].is_object())
            .count();
        if missing == 0 {
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("{missing} scripts and drafts have no vet after a minute");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Reads the scripts listing once, and then what one view of a tab reads,
/// on a library of `scripts` kept scripts. Reports both.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    scripts: u32,
    args: &SqlArgs,
) -> Result<()> {
    seed(root, home, scripts)?;
    let config = format!("{}{CONFIG}", crate::profile::DAEMON_CONFIG);
    let daemon = serve(lg_bin, home, log, &config)?;
    let socket = home.join("lg.sock");
    let request = |kind: &str| serde_json::json!({"kind": kind});
    vetted(&socket)?;
    let before = snapshot(&socket)?;
    let answer = ask(&socket, &request("scripts"))?;
    let after = snapshot(&socket)?;
    for kind in VIEW {
        let answer = ask(&socket, &request(kind))?;
        if answer["kind"] == "error" {
            bail!("the {kind} read failed: {answer}");
        }
    }
    let after_view = snapshot(&socket)?;
    daemon.stop()?;
    if answer["kind"] != "scripts" {
        bail!("the scripts listing failed: {answer}");
    }
    let count = |key: &str| answer[key].as_array().map_or(0, Vec::len);
    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: the scripts listing of {scripts} kept scripts\n\n\
         `cargo xtask profile sql --scripts {scripts}`.\n"
    )?;
    phase(
        &mut report,
        &format!(
            "List the scripts ({} kept, {} drafts wait, {} runs shown)",
            count("scripts"),
            count("drafts"),
            count("runs")
        ),
        &before,
        &after,
    )?;
    phase(
        &mut report,
        "One view of a goals, skills, patches or scripts tab",
        &after,
        &after_view,
    )?;
    if let Some(path) = &args.answers {
        fs::write_string(root.join(path), &serde_json::to_string_pretty(&answer)?)?;
    }
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}");
    Ok(())
}
