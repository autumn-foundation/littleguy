//! The tick polls every run only when the poll has work beyond the
//! assistant: a due schedule or another running run. These tests hold the
//! work that the poll does to the tick.

use autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME;
use autumn_harvest_sqlite::{ExecutionFilter, Stored};

use super::*;

/// A daemon on a hand clock with the offline model, after one message.
async fn chatted(dir: &Path, clock: &HandClock) -> Daemon {
    let hand = clock.clone();
    let mut daemon = Daemon::open(
        &dir.join("lg.db"),
        &config(),
        Arc::new(OfflineModel::new()),
        UID,
        false,
    )
    .unwrap()
    .with_clock(move || hand.now());
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    daemon
}

/// The states of the runs of the nightly pass.
fn passes(daemon: &Daemon) -> Vec<String> {
    let filter = ExecutionFilter::new().workflow_name(CONSOLIDATE_ALL_WORKFLOW_NAME);
    let page = daemon.rt.list_executions(&filter).unwrap();
    page.executions
        .into_iter()
        .map(|run| match run.state {
            Stored::Value(state) => state,
            _ => String::from("?"),
        })
        .collect()
}

/// The time of the next slot of the nightly pass, and the jitter of its
/// schedule. The engine fires a slot up to the jitter after it, at an
/// offset that depends on the date of the slot.
fn next_slot(daemon: &Daemon) -> (Timestamp, jiff::SignedDuration) {
    let schedule = daemon
        .rt
        .list_schedules()
        .unwrap()
        .into_iter()
        .find(|schedule| schedule.workflow_name == CONSOLIDATE_ALL_WORKFLOW_NAME)
        .unwrap();
    let jitter = jiff::SignedDuration::try_from(schedule.jitter).unwrap();
    (schedule.next_run_at.unwrap(), jitter)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_fires_the_nightly_pass_at_its_slot_and_not_before() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    let (slot, jitter) = next_slot(&daemon);

    // The jitter only delays a fire, so a tick before the slot fires none.
    clock.set(&(slot - jiff::SignedDuration::from_secs(1)).to_string());
    daemon.tick().await.unwrap();
    assert_eq!(
        passes(&daemon),
        Vec::<String>::new(),
        "no pass before the slot"
    );

    // Past the slot and its whole jitter, the pass fires on any date.
    clock.set(&(slot + jitter + jiff::SignedDuration::from_secs(1)).to_string());
    daemon.tick().await.unwrap();
    assert_eq!(passes(&daemon).len(), 1, "one pass at the slot");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_drives_a_run_beside_the_assistant_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    // A trigger starts the pass and drives nothing. Only a poll drives it.
    daemon
        .rt
        .trigger_schedule(CONSOLIDATE_ALL_WORKFLOW_NAME, false, None)
        .unwrap();
    assert_eq!(passes(&daemon), vec![String::from("RUNNING")]);

    tick_until(&mut daemon, || false).await;
    assert_eq!(passes(&daemon), vec![String::from("COMPLETED")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_tick_still_answers_the_assistant() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    // Only the assistant runs and nothing is due, and the next message
    // still gets its answer.
    assert!(matches!(daemon.poll_plan().unwrap(), Poll::Idle(Some(_))));
    let Response::Reply { text, .. } = daemon
        .handle_request(UID, request("r-2", "and coffee"))
        .await
    else {
        panic!("no reply");
    };
    // The assertion prints no reply, so a failure logs no conversation.
    assert!(text.contains("and coffee"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_check_finds_the_run_that_a_drive_finds() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    // Each op ends its run, so each message leaves a new run to find.
    for (id, text) in [("r-2", "and coffee"), ("r-3", "and cocoa")] {
        daemon.tick().await.unwrap();
        let Poll::Idle(run) = daemon.poll_plan().unwrap() else {
            panic!("an idle daemon polls");
        };
        let current = sqlite::current_run(&daemon.rt, daemon.routing.assistant()).unwrap();
        assert!(run.is_some());
        assert_eq!(run, current);
        daemon.handle_request(UID, request(id, text)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_with_another_run_polls() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon
        .rt
        .trigger_schedule(CONSOLIDATE_ALL_WORKFLOW_NAME, false, None)
        .unwrap();
    assert_eq!(daemon.poll_plan().unwrap(), Poll::Needed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_tick_replays_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    // The first tick commits after its drive, so the second tick drives
    // once more. From then on nothing commits.
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let drives = daemon.idle_drives;
    // Nothing commits and nothing falls due, so the run blocks where it
    // blocked. The ticks reuse that wait.
    for second in 1..=3 {
        clock.set(&format!("2026-11-14T12:00:0{second}Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(daemon.idle_drives, drives, "a quiet tick drives nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_after_a_message_drives_again() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let Response::Reply { text, .. } = daemon
        .handle_request(UID, request("r-2", "and coffee"))
        .await
    else {
        panic!("no reply");
    };
    assert!(text.contains("and coffee"));
    let drives = daemon.idle_drives;
    daemon.tick().await.unwrap();
    assert_eq!(daemon.idle_drives, drives + 1, "the op committed");
    daemon.tick().await.unwrap();
    assert_eq!(daemon.idle_drives, drives + 1, "and then it is quiet");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_of_another_connection_drives() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    let drives = daemon.idle_drives;
    let other = rusqlite::Connection::open(dir.path().join("lg.db")).unwrap();
    other
        .execute_batch("CREATE TABLE elsewhere (n INTEGER); INSERT INTO elsewhere VALUES (1);")
        .unwrap();
    daemon.tick().await.unwrap();
    assert_eq!(daemon.idle_drives, drives + 1, "a commit leads to a drive");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signal_without_a_drive_reaches_the_run_at_the_next_tick() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    // An op that arrives as a bare signal, with no drive after it, as a
    // send from beside the loop would leave it.
    let op = autumn_harvest_agent::AgentOp::message_with_id("and cocoa", "r-2");
    sqlite::send(&mut daemon.rt, daemon.routing.assistant(), &op, Some("r-2")).unwrap();
    let drives = daemon.idle_drives;
    daemon.tick().await.unwrap();
    assert_eq!(
        daemon.idle_drives,
        drives + 1,
        "the signal leads to a drive"
    );
    let state = sqlite::state(&daemon.rt, daemon.routing.assistant())
        .await
        .unwrap()
        .unwrap();
    let said = serde_json::to_string(&state.transcript).unwrap();
    assert!(said.contains("and cocoa"), "the tick drove the op");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_tick_counts_the_commits_of_a_runtime_apart_from_the_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home").join("lg.db");
    let runtime = dir.path().join("fleet").join("mark.harvest.db");
    // An old home file that no run uses any more. Its count never moves.
    std::fs::create_dir_all(home.parent().unwrap()).unwrap();
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&home).unwrap());
    let extras = Extras {
        runtime: Some(runtime.clone()),
        ..Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &home,
        &config(),
        Arc::new(OfflineModel::new()),
        UID,
        false,
        extras,
    )
    .unwrap();
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let drives = daemon.idle_drives;
    daemon.tick().await.unwrap();
    assert_eq!(daemon.idle_drives, drives, "a quiet tick drives nothing");
    // A commit to the runtime file leads to a drive.
    let op = autumn_harvest_agent::AgentOp::message_with_id("and cocoa", "r-2");
    sqlite::send(&mut daemon.rt, daemon.routing.assistant(), &op, Some("r-2")).unwrap();
    daemon.tick().await.unwrap();
    assert_eq!(
        daemon.idle_drives,
        drives + 1,
        "the runtime commit leads to a drive"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_tick_lists_the_runs_once() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    // The first tick commits after its drive, so the second tick lists
    // once more. From then on nothing commits.
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let lists = daemon.idle_lists;
    // Nothing commits, so the runs are the runs of the last list.
    for second in 1..=3 {
        clock.set(&format!("2026-11-14T12:00:0{second}Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(daemon.idle_lists, lists, "a quiet tick lists nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_starts_after_a_kept_list_polls() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    assert!(matches!(daemon.poll_plan().unwrap(), Poll::Idle(Some(_))));
    // The start of the pass commits, so the check lists again and finds it.
    daemon
        .rt
        .trigger_schedule(CONSOLIDATE_ALL_WORKFLOW_NAME, false, None)
        .unwrap();
    let lists = daemon.idle_lists;
    assert_eq!(daemon.poll_plan().unwrap(), Poll::Needed);
    assert_eq!(daemon.idle_lists, lists + 1, "a commit lists again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_of_another_connection_lists_again() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let lists = daemon.idle_lists;
    let other = rusqlite::Connection::open(dir.path().join("lg.db")).unwrap();
    other
        .execute_batch("CREATE TABLE elsewhere (n INTEGER); INSERT INTO elsewhere VALUES (1);")
        .unwrap();
    assert!(matches!(daemon.poll_plan().unwrap(), Poll::Idle(Some(_))));
    assert_eq!(daemon.idle_lists, lists + 1, "a commit lists again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_drops_the_kept_list() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    assert!(daemon.listed.is_some(), "an idle tick keeps its list");
    // A reload can name another assistant, so the list may name the wrong
    // run.
    let mut next = config();
    next.memory.memory_chars += 1;
    daemon.reload(next).unwrap();
    assert!(daemon.listed.is_none(), "a reload drops the kept list");
    let lists = daemon.idle_lists;
    assert!(matches!(daemon.poll_plan().unwrap(), Poll::Idle(Some(_))));
    assert_eq!(daemon.idle_lists, lists + 1, "the next check lists again");
}

/// How many times the daemon read the wake of the runtime.
fn wake_reads(daemon: &Daemon) -> u64 {
    daemon.wake_reads.load(std::sync::atomic::Ordering::Relaxed)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_tick_reads_the_wake_once() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    // The first tick commits after its drive, so the second tick drives
    // once more. The third tick reads the wake since that drive. From
    // then on nothing commits.
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let _ = daemon.next_wake_ms();
    let reads = wake_reads(&daemon);
    // Nothing commits and nothing falls due, so the wake is the wake of
    // the last read, in the tick and in the view alike.
    for second in 1..=3 {
        clock.set(&format!("2026-11-14T12:00:0{second}Z"));
        daemon.tick().await.unwrap();
        let kept = daemon.next_wake_ms();
        assert_eq!(
            kept,
            daemon.rt.next_wake_at().unwrap(),
            "the kept wake is the wake"
        );
    }
    assert_eq!(wake_reads(&daemon), reads, "a quiet tick reads no wake");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_of_another_connection_reads_the_wake_again() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let reads = wake_reads(&daemon);
    let other = rusqlite::Connection::open(dir.path().join("lg.db")).unwrap();
    other
        .execute_batch("CREATE TABLE elsewhere (n INTEGER); INSERT INTO elsewhere VALUES (1);")
        .unwrap();
    assert!(matches!(daemon.poll_plan().unwrap(), Poll::Idle(Some(_))));
    assert_eq!(
        wake_reads(&daemon),
        reads + 1,
        "a commit reads the wake again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_wake_that_falls_due_polls() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    let wake = daemon.next_wake_ms().unwrap();
    assert!(matches!(daemon.poll_plan().unwrap(), Poll::Idle(Some(_))));
    // At the kept wake the check reads again, and finds the wake due.
    let reads = wake_reads(&daemon);
    clock.set(&Timestamp::from_millisecond(wake).unwrap().to_string());
    assert_eq!(daemon.poll_plan().unwrap(), Poll::Needed);
    assert_eq!(wake_reads(&daemon), reads + 1, "a due wake reads again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_drive_reads_the_wake_since_it() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = chatted(dir.path(), &clock).await;
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    daemon.tick().await.unwrap();
    assert!(
        daemon
            .quiet
            .as_ref()
            .is_some_and(|quiet| quiet.woke.is_some()),
        "a quiet tick keeps the wake since the drive"
    );
    // A message commits, so the next tick drives, and the wait of that
    // drive keeps no wake of the drive before it.
    daemon
        .handle_request(UID, request("r-2", "and coffee"))
        .await;
    daemon.tick().await.unwrap();
    assert!(
        daemon
            .quiet
            .as_ref()
            .is_none_or(|quiet| quiet.woke.is_none()),
        "a drive drops the kept wake"
    );
}

/// Heavy disk work waits until the daemon listens. A failure of it ends the
/// daemon, so no `lg` runs on without its ship (ADR
/// `a-start-leaves-the-disk-to-itself`).
#[cfg(feature = "durability")]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_after_start_ends_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let daemon = chatted(dir.path(), &clock)
        .await
        .with_after_start(|| anyhow::bail!("no ship"));
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let (_handle, jobs) = jobs(UID);
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run(
            daemon,
            listener,
            Links::default(),
            None,
            jobs,
            std::future::pending(),
        ),
    )
    .await
    .expect("the daemon ends by itself");
    assert_eq!(ended.unwrap_err().to_string(), "no ship");
}
