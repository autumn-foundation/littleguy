//! Each tool of the assistant says whether a call that a restart starts
//! again may run again (issue #474).

use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::reversibility::startup_lint;
use littleguy_models::OfflineModel;

use super::*;

/// The startup lint of the tools of a daemon that opens with `config`, by
/// the code of each finding and its tool, and the names of the tools.
fn opened(config: &Config) -> (BTreeSet<(String, String)>, BTreeSet<String>) {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::open(
        &dir.path().join("lg.db"),
        config,
        Arc::new(OfflineModel::new()),
        UID,
        false,
    )
    .unwrap();
    let tools = &daemon.kit.tools;
    let lint = startup_lint(tools)
        .into_iter()
        .map(|lint| (lint.finding.code().to_owned(), lint.tool))
        .collect();
    let names = tools.iter().map(|tool| tool.name().to_owned()).collect();
    (lint, names)
}

/// A config that turns on most tools: the run log, the plans and their
/// wakes, skills, a sandbox, scripts and jobs. The code of the last three
/// runs only on Linux, so another system refuses their sections.
fn broad(dir: &Path) -> Config {
    let mut config = config();
    config.tools.runs = true;
    config.tools.plans = true;
    // A section of a feature that the build leaves out fails the start.
    #[cfg(feature = "refine")]
    {
        config.refine = Some(littleguy_core::RefineConfig::default());
    }
    #[cfg(all(feature = "sandbox", target_os = "linux"))]
    {
        config.sandbox = Some(littleguy_core::SandboxConfig {
            backend: littleguy_core::SandboxBackend::Process,
            network: false,
            approve: littleguy_core::SandboxApprove::Always,
            files: littleguy_core::SandboxFiles::Shared,
            limits: littleguy_core::SandboxLimits::default(),
            env: littleguy_core::RunEnv::default(),
        });
    }
    #[cfg(all(feature = "scripts", target_os = "linux"))]
    {
        config.scripts = Some(littleguy_core::ScriptsConfig {
            dir: Some(dir.join("scripts")),
            network: false,
        });
    }
    #[cfg(all(feature = "jobs", target_os = "linux"))]
    {
        config.jobs = Some(littleguy_core::JobsConfig {
            running: 2,
            limits: littleguy_core::RunLimits::default(),
        });
    }
    #[cfg(not(all(feature = "scripts", target_os = "linux")))]
    let _ = dir;
    config
}

/// The tools that declare no class and are not idempotent, so the engine
/// refuses a call of one that a restart starts again. Each one can land
/// twice: an editor edit, a call of any catalog tool, a script or a job
/// that runs again, and a fetch that logs its page again. A script or
/// skill draft can write over a later draft of its name. A new tool goes
/// here only when it can land twice too. `note` declares `Clean` and
/// takes back its own write (ADR `a-note-takes-back-its-own-write`), so
/// it is no finding, and a restart still refuses it as unknown.
const UNDECLARED: &[&str] = &[
    #[cfg(feature = "acp")]
    "editor_edit",
    #[cfg(feature = "catalog")]
    "execute_tool",
    #[cfg(all(feature = "scripts", target_os = "linux"))]
    "propose_script",
    #[cfg(feature = "skills")]
    "propose_skill",
    #[cfg(all(feature = "scripts", target_os = "linux"))]
    "run_script",
    #[cfg(all(feature = "jobs", target_os = "linux"))]
    "start_job",
    #[cfg(feature = "web")]
    "web_fetch",
];

/// Tools that a restart used to break, and that now run again: the reads,
/// the workspace writes and the keyed writes.
const RUN_AGAIN: &[&str] = &[
    "read_file",
    "write_file",
    "list_files",
    "delete_file",
    #[cfg(feature = "grep-files")]
    "grep_files",
    #[cfg(feature = "search-notes")]
    "search_notes",
    #[cfg(feature = "clock")]
    "now",
    #[cfg(feature = "op-plan")]
    "update_plan",
    #[cfg(feature = "plans")]
    "plan",
    #[cfg(feature = "plans")]
    "list_plans",
    #[cfg(feature = "followups")]
    "wake",
    #[cfg(feature = "self-debug")]
    "run_log",
    #[cfg(feature = "self-debug")]
    "model_usage",
    #[cfg(feature = "notes")]
    "read_note",
];

#[test]
fn each_tool_of_a_broad_config_says_whether_a_restart_may_run_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let (lint, tools) = opened(&broad(dir.path()));
    let found: BTreeSet<(String, String)> = UNDECLARED
        .iter()
        .map(|tool| (String::from("undeclared"), (*tool).to_owned()))
        .collect();
    // No other finding: no tool is retriable without being idempotent, and
    // no declared class is clamped.
    assert_eq!(lint, found);
    for tool in RUN_AGAIN {
        assert!(tools.contains(*tool), "{tool} is not on: {tools:?}");
    }
}
