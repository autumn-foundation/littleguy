use std::collections::{HashMap, HashSet};

use proptest::prelude::*;

use super::*;

fn case(id: &str, side: &str) -> PromptCase {
    PromptCase {
        id: String::from(id),
        task: String::from("Say hi."),
        checks: String::from(r#"[{"contains":"hi"}]"#),
        side: String::from(side),
        source: String::from("owner"),
        created_ms: 10,
    }
}

fn trial(case_id: &str, arm: &str, score: u32, started_ms: i64) -> PromptTrial {
    PromptTrial {
        case_id: String::from(case_id),
        skill_load: None,
        arm: String::from(arm),
        side: String::from("train"),
        round: 0,
        score,
        status: 0,
        rounds: Some(2),
        tokens: Some(100),
        ms: 50,
        started_ms,
        answer: Some(String::from("hi there")),
        trajectory: Some(String::from("{}")),
    }
}

fn used(cost: u64) -> TrialUsage {
    TrialUsage {
        model: String::from("m"),
        calls: 2,
        input_tokens: 10,
        output_tokens: 5,
        cost_usd_micros: cost,
        unpriced: 0,
    }
}

fn new_run<'a>(kind: &'a str, reason: &'a str) -> NewRun<'a> {
    NewRun {
        kind,
        skill: None,
        reason,
        trials: 5,
        margin: 100,
        k: 3,
        key: None,
        report: "{}",
    }
}

fn keyed_run(key: &str) -> NewRun<'_> {
    NewRun {
        key: Some(key),
        ..new_run(OPTIMIZE, "owner")
    }
}

fn end(state: &str) -> RunEnd<'_> {
    RunEnd {
        state,
        note: None,
        version: None,
    }
}

#[test]
fn a_new_text_of_a_case_keeps_its_side() {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores.put_prompt_case(&case("a", "held_out")).unwrap();
    let mut again = case("a", "train");
    again.task = String::from("Say hello.");
    stores.put_prompt_case(&again).unwrap();
    let cases = stores.prompt_cases().unwrap();
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].task, "Say hello.");
    assert_eq!(cases[0].side, "held_out");
    assert!(stores.delete_prompt_case("a").unwrap());
    assert!(!stores.delete_prompt_case("a").unwrap());
    assert_eq!(stores.prompt_cases().unwrap().len(), 0);
}

#[test]
fn only_one_run_is_open_at_a_time() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let first = stores
        .queue_prompt_run(&new_run(OPTIMIZE, "owner"), 10)
        .unwrap()
        .unwrap();
    assert_eq!(
        stores
            .queue_prompt_run(&new_run(CHECK, "model"), 11)
            .unwrap(),
        None
    );
    let next = stores.next_prompt_run().unwrap().unwrap();
    assert_eq!(next.id, first);
    assert_eq!(next.kind, OPTIMIZE);
    assert_eq!(next.state, "queued");
    assert!(next.is_open());
    assert!(stores.finish_prompt_run(first, end("no_gain"), 20).unwrap());
    assert!(!stores.finish_prompt_run(first, end("gain"), 21).unwrap());
    assert!(stores.next_prompt_run().unwrap().is_none());
    assert!(
        stores
            .queue_prompt_run(&new_run(CHECK, "model"), 30)
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_saved_report_marks_the_run_running_and_a_restart_requeues_it() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .queue_prompt_run(&new_run(OPTIMIZE, "owner"), 10)
        .unwrap()
        .unwrap();
    assert!(stores.save_prompt_run(id, r#"{"step":"edit"}"#).unwrap());
    let run = stores.prompt_run(id).unwrap().unwrap();
    assert_eq!(run.state, "running");
    assert_eq!(run.report, r#"{"step":"edit"}"#);
    assert_eq!(stores.requeue_running_prompt_runs().unwrap(), 1);
    assert_eq!(stores.prompt_run(id).unwrap().unwrap().state, "queued");
}

#[test]
fn trials_keep_their_answers_until_the_run_ends() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .queue_prompt_run(&new_run(OPTIMIZE, "owner"), 10)
        .unwrap()
        .unwrap();
    assert!(
        stores
            .record_prompt_trial(id, &trial("a", "base", 1000, 100), &[used(300)])
            .unwrap()
    );
    assert!(
        stores
            .record_prompt_trial(id, &trial("a", "c0", 0, 200), &[used(500)])
            .unwrap()
    );
    let trials = stores.prompt_trials(id).unwrap();
    assert_eq!(trials.len(), 2);
    assert_eq!(trials[0].arm, "base");
    assert_eq!(trials[0].answer.as_deref(), Some("hi there"));
    assert_eq!(stores.prompt_trials_since(150).unwrap(), 1);
    let spend = stores
        .off_ledger_spend(&[crate::off_ledger::PROMPT_EVALS], 0)
        .unwrap();
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0].1.cost_usd_micros, 800);
    assert_eq!(spend[0].1.calls, 4);
    assert_eq!(stores.prompt_trial_mean_cost(10).unwrap(), Some(400));

    let version = RunEnd {
        state: "gain",
        note: Some("c0 fixed 2"),
        version: Some(4),
    };
    assert!(stores.finish_prompt_run(id, version, 300).unwrap());
    let trials = stores.prompt_trials(id).unwrap();
    assert!(
        trials
            .iter()
            .all(|t| t.answer.is_none() && t.trajectory.is_none())
    );
    let run = stores.prompt_run(id).unwrap().unwrap();
    assert_eq!(run.version, Some(4));
    assert_eq!(run.note.as_deref(), Some("c0 fixed 2"));
    assert!(
        !stores
            .record_prompt_trial(id, &trial("a", "base", 1000, 400), &[])
            .unwrap()
    );
}

#[test]
fn old_finished_runs_are_pruned_with_their_trials() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let mut first = None;
    for n in 0..=MAX_LOGGED_RUNS {
        let run = if n == 0 {
            keyed_run("wake-1")
        } else {
            new_run(OPTIMIZE, "owner")
        };
        let id = stores.queue_prompt_run(&run, n).unwrap().unwrap();
        first.get_or_insert(id);
        stores
            .record_prompt_trial(id, &trial("a", "base", 1000, n), &[used(1)])
            .unwrap();
        stores.finish_prompt_run(id, end("no_gain"), n).unwrap();
    }
    let first = first.unwrap();
    assert!(stores.prompt_run(first).unwrap().is_none());
    assert_eq!(stores.prompt_trials(first).unwrap().len(), 0);
    let kept = stores.prompt_runs(500).unwrap();
    assert_eq!(i64::try_from(kept.len()).unwrap(), MAX_LOGGED_RUNS);
    // The prune deletes the key with its run. The key then queues a new run.
    assert_eq!(stores.keyed_prompt_run("wake-1").unwrap(), None);
    let again = stores.queue_prompt_run(&keyed_run("wake-1"), 500).unwrap();
    assert!(again.is_some_and(|id| id > first));
}

#[test]
fn meta_values_are_replaced() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.prompt_meta("model").unwrap(), None);
    stores.set_prompt_meta("model", "a").unwrap();
    stores.set_prompt_meta("model", "b").unwrap();
    assert_eq!(stores.prompt_meta("model").unwrap().as_deref(), Some("b"));
}

/// Issue 313: a second request with a key gets the run of the first, while
/// the run is open and after the run ends.
#[test]
fn a_key_gets_its_first_run_also_after_it_ended() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.keyed_prompt_run("wake-1").unwrap(), None);
    let first = stores.queue_prompt_run(&keyed_run("wake-1"), 10).unwrap();
    let first = first.unwrap();
    assert_eq!(stores.keyed_prompt_run("wake-1").unwrap(), Some(first));
    assert_eq!(
        stores.queue_prompt_run(&keyed_run("wake-1"), 11).unwrap(),
        Some(first),
        "an open run answers its key"
    );
    assert_eq!(
        stores.queue_prompt_run(&keyed_run("wake-2"), 11).unwrap(),
        None,
        "another key waits for the open run"
    );
    assert!(stores.finish_prompt_run(first, end("no_gain"), 20).unwrap());
    assert_eq!(
        stores.queue_prompt_run(&keyed_run("wake-1"), 30).unwrap(),
        Some(first),
        "an ended run answers its key"
    );
    let second = stores.queue_prompt_run(&keyed_run("wake-2"), 31).unwrap();
    assert!(second.is_some_and(|id| id != first));
    let unkeyed = stores.queue_prompt_run(&new_run(OPTIMIZE, "owner"), 40);
    assert_eq!(
        unkeyed.unwrap(),
        None,
        "a request with no key waits for the open run"
    );
    assert_eq!(stores.prompt_runs(10).unwrap().len(), 2);
}

/// A step of the key model: queue with an optional key, or end the open run.
#[derive(Debug, Clone)]
enum KeyStep {
    Queue(Option<u8>),
    End,
}

fn key_step() -> impl Strategy<Value = KeyStep> {
    prop_oneof![
        3 => proptest::option::of(0..4_u8).prop_map(KeyStep::Queue),
        1 => Just(KeyStep::End),
    ]
}

proptest! {
    /// Issue 313: one key queues at most one run. A request with that key
    /// always gets the id of that run. At most one run is open.
    #[test]
    fn one_key_queues_at_most_one_run(steps in prop::collection::vec(key_step(), 1..30)) {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mut runs: HashMap<String, i64> = HashMap::new();
        let mut ids: HashSet<i64> = HashSet::new();
        let mut open: Option<i64> = None;
        for (n, step) in (0_i64..).zip(steps) {
            match step {
                KeyStep::Queue(key) => {
                    let key = key.map(|k| format!("wake-{k}"));
                    let run = NewRun { key: key.as_deref(), ..new_run(OPTIMIZE, "owner") };
                    let got = stores.queue_prompt_run(&run, n).unwrap();
                    let known = key.as_ref().and_then(|key| runs.get(key).copied());
                    match (known, open) {
                        (Some(id), _) => prop_assert_eq!(got, Some(id)),
                        (None, Some(_)) => prop_assert_eq!(got, None),
                        (None, None) => {
                            prop_assert!(got.is_some());
                            let id = got.unwrap();
                            prop_assert!(ids.insert(id), "a new run has a new id");
                            open = Some(id);
                            if let Some(key) = key {
                                runs.insert(key, id);
                            }
                        }
                    }
                }
                KeyStep::End => {
                    if let Some(id) = open.take() {
                        prop_assert!(stores.finish_prompt_run(id, end("no_gain"), n).unwrap());
                    }
                }
            }
            for (key, id) in &runs {
                prop_assert_eq!(stores.keyed_prompt_run(key).unwrap(), Some(*id));
            }
            let listed = stores.next_prompt_run().unwrap().map(|run| run.id);
            prop_assert_eq!(listed, open);
            prop_assert_eq!(stores.prompt_runs(100).unwrap().len(), ids.len());
        }
    }
}

/// Issue 313: a file of schema 31 has no key column. `SqliteStores::open`
/// adds it.
#[test]
fn an_old_run_table_gains_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lg.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE prompt_runs (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                kind        TEXT NOT NULL,
                reason      TEXT NOT NULL,
                state       TEXT NOT NULL DEFAULT 'queued',
                trials      INTEGER NOT NULL,
                margin      INTEGER NOT NULL,
                k           INTEGER NOT NULL,
                note        TEXT,
                report      TEXT NOT NULL DEFAULT '{}',
                version     INTEGER,
                created_ms  INTEGER NOT NULL,
                finished_ms INTEGER
            );
            INSERT INTO prompt_runs (kind, reason, trials, margin, k, created_ms, state)
                VALUES ('optimize', 'owner', 5, 100, 3, 1, 'no_gain');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 31).unwrap();
    }
    let stores = SqliteStores::open(&path).unwrap();
    assert_eq!(stores.prompt_runs(10).unwrap().len(), 1);
    let id = stores.queue_prompt_run(&keyed_run("wake-1"), 2).unwrap();
    assert!(id.is_some());
    assert_eq!(stores.keyed_prompt_run("wake-1").unwrap(), id);
}

/// ADR `a-kept-skill-improves`.
#[test]
fn a_run_on_a_skill_stays_out_of_the_prompt() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let improve = |skill: &'static str| NewRun {
        skill: Some(skill),
        ..new_run(IMPROVE, "owner")
    };
    let queue = |run: &NewRun<'_>| stores.queue_prompt_run(run, 1).unwrap();
    let note = queue(&improve("note")).unwrap();
    assert_eq!(queue(&improve("note")), None, "one open run for each skill");
    let mail = queue(&improve("mail")).unwrap();
    let prompt = queue(&new_run(OPTIMIZE, "owner")).unwrap();
    assert_eq!(queue(&new_run(CHECK, "model changed")), None);

    // They run in the order that they came.
    assert_eq!(stores.next_prompt_run().unwrap().unwrap().id, note);
    assert_eq!(stores.open_prompt_run().unwrap().unwrap().id, prompt);
    let ids = |runs: Vec<PromptRun>| runs.iter().map(|run| run.id).collect::<Vec<_>>();
    assert_eq!(ids(stores.prompt_runs(9).unwrap()), [prompt]);
    assert_eq!(ids(stores.refine_runs(2).unwrap()), [prompt, mail]);
    assert_eq!(ids(stores.improve_runs(None, 9).unwrap()), [mail, note]);
    let of_note = stores.improve_runs(Some("note"), 9).unwrap();
    assert_eq!(of_note[0].skill.as_deref(), Some("note"));
    assert_eq!(ids(of_note), [note]);

    let loaded = PromptTrial {
        skill_load: Some(String::from("not_seen")),
        ..trial("k0", "base", 0, 5)
    };
    assert!(
        stores
            .record_prompt_trial(note, &loaded, &[used(7)])
            .unwrap()
    );
    assert!(
        stores
            .record_prompt_trial(prompt, &trial("k0", "base", 0, 5), &[used(9)])
            .unwrap()
    );
    let kept = stores.prompt_trials(note).unwrap().remove(0);
    assert_eq!(kept.skill_load.as_deref(), Some("not_seen"));
    let cost = |ledger| {
        let spend = stores.off_ledger_spend(&[ledger], 0).unwrap();
        spend
            .iter()
            .map(|(_, row)| row.cost_usd_micros)
            .sum::<u64>()
    };
    assert_eq!(cost(crate::off_ledger::SKILL_IMPROVE), 7);
    assert_eq!(cost(crate::off_ledger::PROMPT_EVALS), 9);
}
