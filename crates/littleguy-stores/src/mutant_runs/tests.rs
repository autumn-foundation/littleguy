use super::*;

const DAY: i64 = 86_400_000;

fn new_run(branch: &str, head: &str) -> NewMutantRun {
    NewMutantRun {
        project: String::from("app"),
        branch: branch.to_owned(),
        head: head.to_owned(),
        fork: String::from("f0"),
        files: vec![String::from("src/calc.rs")],
        tests: vec![String::from("src/calc/tests.rs")],
    }
}

fn gain() -> MutantEnding {
    MutantEnding {
        verdict: String::from("gain"),
        reason: String::new(),
        counted: 5,
        lost: 0,
        gained: 2,
        missed: 1,
        survivors: vec![String::from("src/calc.rs:2:32: replace > with ==")],
    }
}

fn store() -> SqliteStores {
    SqliteStores::open_in_memory().unwrap()
}

#[test]
fn a_queued_run_waits_and_is_the_latest_of_its_branch() {
    let stores = store();
    let id = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    let run = stores.latest_mutant_run("app", "lg/a/x").unwrap().unwrap();
    assert_eq!(run.id, id);
    assert_eq!(run.state, RunState::Queued);
    assert_eq!(run.files, vec!["src/calc.rs"]);
    assert_eq!(run.tests, vec!["src/calc/tests.rs"]);
    assert_eq!(stores.next_mutant_run().unwrap().map(|r| r.id), Some(id));
    assert!(stores.latest_mutant_run("app", "lg/a/y").unwrap().is_none());
}

#[test]
fn the_same_head_again_keeps_its_run() {
    let stores = store();
    let one = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    let two = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 2_000)
        .unwrap();
    assert_eq!(one, two);
}

#[test]
fn a_new_head_supersedes_the_old_run() {
    let stores = store();
    let old = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    assert_eq!(
        stores.start_mutant_run(old, 1_100, 10).unwrap(),
        Start::Started
    );
    let new = stores
        .queue_mutant_run(&new_run("lg/a/x", "h2"), 2_000)
        .unwrap();
    assert_ne!(old, new);
    assert_eq!(
        stores.mutant_run(old).unwrap().unwrap().state,
        RunState::Superseded
    );
    // The old run cannot record its end any more.
    assert!(!stores.finish_mutant_run(old, &gain(), 3_000).unwrap());
    assert_eq!(
        stores
            .latest_mutant_run("app", "lg/a/x")
            .unwrap()
            .unwrap()
            .id,
        new
    );
    // Another branch keeps its own run.
    let other = stores
        .queue_mutant_run(&new_run("lg/a/y", "h1"), 2_000)
        .unwrap();
    assert_eq!(
        stores.mutant_run(other).unwrap().unwrap().state,
        RunState::Queued
    );
}

#[test]
fn a_run_ends_with_its_verdict() {
    let stores = store();
    let id = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    assert_eq!(
        stores.start_mutant_run(id, 1_100, 10).unwrap(),
        Start::Started
    );
    assert!(stores.next_mutant_run().unwrap().is_none());
    assert!(stores.finish_mutant_run(id, &gain(), 2_000).unwrap());
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.state, RunState::Done);
    assert_eq!(run.verdict.as_deref(), Some("gain"));
    assert_eq!(
        (run.counted, run.lost, run.gained, run.missed),
        (5, 0, 2, 1)
    );
    assert_eq!(run.survivors.len(), 1);
    assert_eq!(run.started_ms, Some(1_100));
    assert_eq!(run.ended_ms, Some(2_000));
    // A second end changes nothing.
    assert!(!stores.finish_mutant_run(id, &gain(), 3_000).unwrap());
}

#[test]
fn the_daily_cap_holds_a_run_back() {
    let stores = store();
    let a = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    let b = stores
        .queue_mutant_run(&new_run("lg/a/y", "h1"), 1_000)
        .unwrap();
    assert_eq!(
        stores.start_mutant_run(a, 2_000, 1).unwrap(),
        Start::Started
    );
    assert_eq!(stores.start_mutant_run(b, 3_000, 1).unwrap(), Start::AtCap);
    let held = stores.mutant_run(b).unwrap().unwrap();
    assert_eq!(held.state, RunState::Queued);
    assert_eq!(held.note, AT_THE_CAP);
    // A day after the first start, the next one may start.
    assert_eq!(
        stores.start_mutant_run(b, 2_000 + DAY, 1).unwrap(),
        Start::Started
    );
    assert_eq!(stores.mutant_run(b).unwrap().unwrap().note, "");
    // A run that is not queued does not start.
    assert_eq!(
        stores.start_mutant_run(b, 2_000 + DAY, 5).unwrap(),
        Start::Gone
    );
    assert_eq!(stores.start_mutant_run(999, 1, 5).unwrap(), Start::Gone);
}

#[test]
fn a_restart_puts_a_running_run_back() {
    let stores = store();
    let id = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    stores.start_mutant_run(id, 1_100, 10).unwrap();
    assert_eq!(stores.requeue_running_mutant_runs().unwrap(), 1);
    assert_eq!(stores.next_mutant_run().unwrap().map(|r| r.id), Some(id));
}

#[test]
fn the_log_lists_newest_first_and_counts_the_fires() {
    let stores = store();
    let mut ids = Vec::new();
    for (n, verdict) in ["gain", "no_gain", "no_gain"].iter().enumerate() {
        let branch = format!("lg/a/t{n}");
        let id = stores
            .queue_mutant_run(&new_run(&branch, "h"), 1_000)
            .unwrap();
        stores.start_mutant_run(id, 1_000, 10).unwrap();
        let ending = MutantEnding {
            verdict: (*verdict).to_owned(),
            ..gain()
        };
        stores.finish_mutant_run(id, &ending, 2_000).unwrap();
        ids.push(id);
    }
    let mut other = new_run("lg/a/z", "h");
    other.project = String::from("web");
    stores.queue_mutant_run(&other, 1_000).unwrap();
    let log = stores.mutant_runs(Some("app"), 10).unwrap();
    assert_eq!(
        log.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[2], ids[1], ids[0]]
    );
    assert_eq!(stores.mutant_runs(None, 10).unwrap().len(), 4);
    assert_eq!(stores.mutant_runs(Some("app"), 1).unwrap().len(), 1);
    assert_eq!(stores.mutant_gate_fired(Some("app")).unwrap(), 2);
    assert_eq!(stores.mutant_gate_fired(Some("web")).unwrap(), 0);
}

#[test]
fn an_opened_run_keeps_its_pr() {
    let stores = store();
    let id = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    stores
        .mark_mutant_run_opened(id, "https://pr/1", Opener::Owner)
        .unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.pr_url.as_deref(), Some("https://pr/1"));
    assert_eq!(run.opened_by, Some(Opener::Owner));
}

/// Queues, starts and ends a run of `branch` at `head` with `verdict`.
fn ended(stores: &SqliteStores, branch: &str, head: &str, verdict: &str, at: i64) -> i64 {
    let id = stores.queue_mutant_run(&new_run(branch, head), at).unwrap();
    assert_eq!(
        stores.start_mutant_run(id, at, 200).unwrap(),
        Start::Started
    );
    let ending = MutantEnding {
        verdict: verdict.to_owned(),
        ..gain()
    };
    assert!(stores.finish_mutant_run(id, &ending, at + 1).unwrap());
    id
}

#[test]
fn old_finished_runs_go_but_the_latest_unopened_run_of_each_branch_stays() {
    let stores = store();
    // The lone branch ends first, so the window of the newest runs does
    // not hold it.
    let lone = ended(&stores, "lg/a/lone", "h", "gain", 0);
    // An opened branch needs its run no more.
    let opened = ended(&stores, "lg/a/opened", "h", "gain", 10);
    stores
        .mark_mutant_run_opened(opened, "https://pr/1", Opener::Agent)
        .unwrap();
    // Each run is a new head of one branch, done before the next push.
    let ids: Vec<i64> = (0..6)
        .map(|n| ended(&stores, "lg/a/x", &format!("h{n}"), "gain", 1_000 + n))
        .collect();
    let waiting = stores
        .queue_mutant_run(&new_run("lg/a/wait", "h"), 5_000)
        .unwrap();
    stores.prune_mutant_runs(3).unwrap();
    let mut left: Vec<i64> = stores
        .mutant_runs(None, 100)
        .unwrap()
        .iter()
        .map(|run| run.id)
        .collect();
    left.sort_unstable();
    let mut want = vec![lone, ids[3], ids[4], ids[5], waiting];
    want.sort_unstable();
    assert_eq!(left, want);
}

#[test]
fn the_fire_count_outlives_the_prune() {
    let stores = store();
    for n in 0..4 {
        ended(&stores, "lg/a/x", &format!("h{n}"), "no_gain", n);
    }
    ended(&stores, "lg/b/y", "h", "gain", 10);
    stores.prune_mutant_runs(1).unwrap();
    assert!(stores.mutant_runs(None, 100).unwrap().len() < 4);
    assert_eq!(stores.mutant_gate_fired(None).unwrap(), 4);
    assert_eq!(stores.mutant_gate_fired(Some("app")).unwrap(), 4);
    assert_eq!(stores.mutant_gate_fired(Some("other")).unwrap(), 0);
}

#[test]
fn a_run_finds_the_pr_of_its_branch_past_many_newer_runs() {
    let stores = store();
    let first = ended(&stores, "lg/a/x", "h0", "gain", 0);
    let url = "https://github.com/acme/app/pull/7";
    stores
        .mark_mutant_run_opened(first, url, Opener::Agent)
        .unwrap();
    for n in 1..=250 {
        stores
            .queue_mutant_run(&new_run(&format!("lg/a/y{n}"), "h"), n)
            .unwrap();
    }
    let later = ended(&stores, "lg/a/x", "h1", "gain", 300);
    let run = |id: i64| stores.mutant_run(id).unwrap().unwrap();
    let opened = stores.mutant_run_with_pr(&run(later)).unwrap().unwrap();
    assert_eq!((opened.id, opened.pr_url.as_deref()), (first, Some(url)));
    // Another branch has no PR.
    assert_eq!(stores.mutant_run_with_pr(&run(later - 1)).unwrap(), None);
}

#[test]
fn each_run_that_waits_at_the_cap_says_so() {
    let stores = store();
    ended(&stores, "lg/a/x", "h", "gain", 1_000);
    let first = stores
        .queue_mutant_run(&new_run("lg/a/y", "h"), 2_000)
        .unwrap();
    let second = stores
        .queue_mutant_run(&new_run("lg/a/z", "h"), 2_001)
        .unwrap();
    assert_eq!(
        stores.start_mutant_run(first, 3_000, 1).unwrap(),
        Start::AtCap
    );
    for id in [first, second] {
        assert_eq!(stores.mutant_run(id).unwrap().unwrap().note, AT_THE_CAP);
    }
    // One day after the last start, the cap lets the next run start.
    assert_eq!(
        stores.start_mutant_run(first, 1_000 + DAY_MS, 1).unwrap(),
        Start::Started
    );
    assert_eq!(stores.mutant_run(first).unwrap().unwrap().note, "");
}

#[test]
fn a_superseded_run_does_not_start_and_its_head_queues_anew() {
    let stores = store();
    let old = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1)
        .unwrap();
    let new = stores
        .queue_mutant_run(&new_run("lg/a/x", "h2"), 2)
        .unwrap();
    assert_eq!(stores.start_mutant_run(old, 3, 10).unwrap(), Start::Gone);
    assert_eq!(stores.start_mutant_run(999, 3, 10).unwrap(), Start::Gone);
    // The old head pushed again gets a new run, not the superseded one.
    let again = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 4)
        .unwrap();
    assert_ne!(again, old);
    assert_eq!(
        stores.mutant_run(new).unwrap().unwrap().state,
        RunState::Superseded
    );
    // A done head pushed again keeps its run.
    assert_eq!(
        stores.start_mutant_run(again, 5, 10).unwrap(),
        Start::Started
    );
    assert!(stores.finish_mutant_run(again, &gain(), 6).unwrap());
    assert_eq!(
        stores
            .queue_mutant_run(&new_run("lg/a/x", "h1"), 7)
            .unwrap(),
        again
    );
}

#[test]
fn a_restart_requeues_only_running_runs() {
    let stores = store();
    let done = ended(&stores, "lg/a/x", "h", "gain", 1);
    let queued = stores.queue_mutant_run(&new_run("lg/a/y", "h"), 2).unwrap();
    let running = stores.queue_mutant_run(&new_run("lg/a/z", "h"), 3).unwrap();
    stores.start_mutant_run(running, 4, 10).unwrap();
    assert_eq!(stores.requeue_running_mutant_runs().unwrap(), 1);
    let state = |id| stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(state(done).state, RunState::Done);
    assert_eq!(state(queued).state, RunState::Queued);
    assert_eq!(state(running).state, RunState::Queued);
    assert_eq!(state(running).started_ms, None);
}

#[test]
fn a_run_that_stops_three_times_ends_unmeasured() {
    let stores = store();
    let id = stores.queue_mutant_run(&new_run("lg/a/x", "h"), 1).unwrap();
    for at in 0..i64::from(MAX_TRIES) {
        assert_eq!(
            stores.start_mutant_run(id, 10 + at, 100).unwrap(),
            Start::Started
        );
        // The daemon stops mid-run, and the next one puts it back.
        assert_eq!(stores.requeue_running_mutant_runs().unwrap(), 1);
    }
    assert_eq!(stores.start_mutant_run(id, 20, 100).unwrap(), Start::Gone);
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.state, RunState::Done);
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert_eq!(run.reason, TOO_MANY_TRIES);
    assert_eq!(stores.next_mutant_run().unwrap(), None);
}

#[test]
fn a_start_counts_against_the_cap_after_a_restart() {
    let stores = store();
    let a = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    let b = stores
        .queue_mutant_run(&new_run("lg/a/y", "h1"), 1_000)
        .unwrap();
    assert_eq!(
        stores.start_mutant_run(a, 2_000, 1).unwrap(),
        Start::Started
    );
    // The daemon stops mid-run. The start still uses the place of the day.
    assert_eq!(stores.requeue_running_mutant_runs().unwrap(), 1);
    assert_eq!(stores.start_mutant_run(a, 3_000, 1).unwrap(), Start::AtCap);
    assert_eq!(stores.start_mutant_run(b, 3_000, 1).unwrap(), Start::AtCap);
    // The prune does not give the place back.
    stores.prune_mutant_runs(0).unwrap();
    assert_eq!(stores.start_mutant_run(b, 4_000, 1).unwrap(), Start::AtCap);
    assert_eq!(
        stores.start_mutant_run(a, 2_000 + DAY, 1).unwrap(),
        Start::Started
    );
}

#[test]
fn a_run_with_progress_goes_on_after_a_restart_and_takes_one_place() {
    let stores = store();
    let id = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    // A run that waits saves nothing.
    assert!(!stores.save_mutant_progress(id, "{}", "n", true).unwrap());
    assert_eq!(stores.mutant_progress(id).unwrap(), None);
    stores.start_mutant_run(id, 2_000, 1).unwrap();
    // Each step gives the tries back, so many restarts do not end the run.
    for step in 0..10 {
        let text = format!("step {step}");
        assert!(
            stores
                .save_mutant_progress(id, &text, "measured 8 of 20 mutants", true)
                .unwrap()
        );
        assert_eq!(stores.requeue_running_mutant_runs().unwrap(), 1);
        // The cap of the day is one run, and this run has that place.
        assert_eq!(
            stores.start_mutant_run(id, 3_000 + step, 1).unwrap(),
            Start::Started
        );
        assert_eq!(stores.mutant_progress(id).unwrap(), Some(text));
    }
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.note, "measured 8 of 20 mutants");
    assert!(stores.finish_mutant_run(id, &gain(), 9_000).unwrap());
    assert_eq!(stores.mutant_progress(id).unwrap(), None);
    assert_eq!(stores.mutant_run(id).unwrap().unwrap().note, "");
}

#[test]
fn a_run_that_makes_no_progress_ends() {
    let stores = store();
    let id = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    for at in 0..i64::from(MAX_TRIES) {
        assert_eq!(
            stores.start_mutant_run(id, 10 + at, 1).unwrap(),
            Start::Started
        );
        stores.save_mutant_progress(id, "{}", "n", false).unwrap();
        stores.requeue_running_mutant_runs().unwrap();
    }
    assert_eq!(stores.start_mutant_run(id, 20, 1).unwrap(), Start::Gone);
}

#[test]
fn a_new_head_drops_the_progress_of_the_old_one() {
    let stores = store();
    let old = stores
        .queue_mutant_run(&new_run("lg/a/x", "h1"), 1_000)
        .unwrap();
    stores.start_mutant_run(old, 2_000, 10).unwrap();
    stores.save_mutant_progress(old, "{}", "", true).unwrap();
    stores
        .queue_mutant_run(&new_run("lg/a/x", "h2"), 3_000)
        .unwrap();
    assert_eq!(stores.mutant_progress(old).unwrap(), None);
    assert!(!stores.save_mutant_progress(old, "{}", "", true).unwrap());
}

#[test]
fn a_project_keeps_the_build_that_fits_for_a_day() {
    let stores = store();
    let whole = MutantBuild::default();
    let small = MutantBuild {
        frugal: true,
        small: true,
    };
    assert_eq!(stores.mutant_build("app", 5).unwrap(), whole);
    let frugal = MutantBuild {
        frugal: true,
        small: false,
    };
    stores.keep_mutant_build("app", frugal, 5).unwrap();
    assert_eq!(stores.mutant_build("app", 6).unwrap(), frugal);
    stores.keep_mutant_build("app", small, 10).unwrap();
    assert_eq!(stores.mutant_build("app", 9 + DAY).unwrap(), small);
    // Another project learns its own, and a day later a run tries again.
    assert_eq!(stores.mutant_build("web", 11).unwrap(), whole);
    assert_eq!(stores.mutant_build("app", 10 + DAY).unwrap(), whole);
}
