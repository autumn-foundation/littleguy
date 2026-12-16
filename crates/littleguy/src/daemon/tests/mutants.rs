//! The owner's side of the mutant gate on the daemon (ADR
//! `a-test-proves-its-kills`): the no-gain log and its refusals.

use littleguy_stores::mutant_runs::{MutantEnding, NewMutantRun};

use super::*;

fn sandbox(backend: littleguy_core::SandboxBackend) -> littleguy_core::SandboxConfig {
    littleguy_core::SandboxConfig {
        backend,
        network: true,
        approve: littleguy_core::SandboxApprove::Always,
        files: littleguy_core::SandboxFiles::Shared,
        limits: littleguy_core::SandboxLimits::default(),
        env: littleguy_core::RunEnv::default(),
    }
}

#[test]
fn the_mutant_runner_runs_only_on_the_host_backend() {
    let mut config = config();
    assert!(super::super::reload::mutant_sandbox(&config).is_none());
    config.sandbox = Some(sandbox(littleguy_core::SandboxBackend::Process));
    assert!(super::super::reload::mutant_sandbox(&config).is_none());
    config.sandbox = Some(sandbox(littleguy_core::SandboxBackend::Host {
        work_dir: None,
    }));
    assert!(super::super::reload::mutant_sandbox(&config).is_some());
}

/// Queues a run of `branch` and ends it with `verdict`.
fn ended(stores: &littleguy_stores::SqliteStores, branch: &str, verdict: &str) -> i64 {
    let run = NewMutantRun {
        project: String::from("app"),
        branch: branch.to_owned(),
        head: String::from("0123456789abcdef0123"),
        fork: String::from("f"),
        files: vec![String::from("src/calc.rs")],
        tests: vec![String::from("src/calc/tests.rs")],
    };
    let id = stores.queue_mutant_run(&run, 1).unwrap();
    stores.start_mutant_run(id, 2, 10).unwrap();
    let ending = MutantEnding {
        verdict: verdict.to_owned(),
        reason: String::new(),
        counted: 4,
        lost: 1,
        gained: 0,
        missed: 2,
        survivors: vec![String::from("src/calc.rs:1:37: replace + with - in add")],
    };
    assert!(stores.finish_mutant_run(id, &ending, 3).unwrap());
    id
}

#[tokio::test]
async fn the_owner_reads_the_no_gain_log() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config(),
        Arc::new(MemoryModel::default()),
        UID,
        false,
    )
    .unwrap();
    let stores = daemon.kit.stores().unwrap();
    let lost = ended(&stores, "lg/mark/a", "no_gain");
    ended(&stores, "lg/mark/b", "gain");

    let listing = daemon
        .handle_request(UID, Request::MutantRuns { project: None })
        .await;
    let Response::MutantRuns { runs, fired } = &listing else {
        panic!("the request gave no log");
    };
    assert_eq!(*fired, 1);
    assert_eq!(runs.len(), 2);
    let entry = runs.iter().find(|run| run.id == lost).unwrap();
    assert_eq!(entry.verdict.as_deref(), Some("no_gain"));
    assert_eq!((entry.lost, entry.missed), (1, 2));
    let (text, _) = crate::client::render(&listing);
    assert!(text.contains("no gain 1 times"));
    assert!(text.contains("survives: src/calc.rs:1:37"));

    // Another project has no runs.
    let other = daemon
        .handle_request(
            UID,
            Request::MutantRuns {
                project: Some(String::from("other")),
            },
        )
        .await;
    assert!(
        matches!(&other, Response::MutantRuns { runs, fired: 0 } if runs.is_empty()),
        "another project shows runs"
    );

    // With no gate, an open fails and says why.
    let open = daemon
        .handle_request(UID, Request::OpenMutantBranch { id: lost })
        .await;
    let Response::Error { message } = &open else {
        panic!("an open with no gate went on");
    };
    assert!(message.contains("host backend"));

    // Only the owner reads the log.
    let refused = daemon
        .handle_request(UID + 1, Request::MutantRuns { project: None })
        .await;
    assert!(
        matches!(refused, Response::Error { .. }),
        "a stranger read the log"
    );
}

#[test]
fn the_log_shows_each_kind_of_run() {
    use crate::protocol::MutantRunEntry;
    let (empty, _) = crate::client::render(&Response::MutantRuns {
        runs: Vec::new(),
        fired: 0,
    });
    assert_eq!(empty, "no mutant runs");
    let run = |verdict: &str| MutantRunEntry {
        id: 1,
        project: String::from("app"),
        branch: String::from("lg/mark/a"),
        head: String::from("0123456789abcdef0123"),
        state: String::from("done"),
        verdict: Some(verdict.to_owned()),
        reason: String::new(),
        counted: 4,
        lost: 0,
        gained: 1,
        missed: 3,
        survivors: Vec::new(),
        tests: Vec::new(),
        queued_ms: 0,
        ended_ms: Some(1),
        pr_url: None,
        opened_by: None,
    };
    let unmeasured = MutantRunEntry {
        reason: String::from("the host has no cargo-mutants"),
        ..run("unmeasured")
    };
    let opened = MutantRunEntry {
        pr_url: Some(String::from("https://github.com/acme/app/pull/7")),
        opened_by: Some(String::from("owner")),
        ..run("no_gain")
    };
    let (text, _) = crate::client::render(&Response::MutantRuns {
        runs: vec![unmeasured, opened],
        fired: 1,
    });
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[1],
        "run 1: app lg/mark/a at 0123456789ab, unmeasured, the host has no cargo-mutants"
    );
    assert!(
        lines[2].contains("4 counted, 1 gained, 0 lost, 3 missed"),
        "{text}"
    );
    assert!(
        lines[2].ends_with("opened by the owner: https://github.com/acme/app/pull/7"),
        "{text}"
    );
    let (opened, _) = crate::client::render(&Response::MutantBranchOpened {
        id: 1,
        url: String::from("https://github.com/acme/app/pull/7"),
    });
    assert!(
        opened.contains("https://github.com/acme/app/pull/7"),
        "{opened}"
    );
}
