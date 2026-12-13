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
        .queue_prompt_run(OPTIMIZE, "owner", 5, 100, 3, 10)
        .unwrap()
        .unwrap();
    assert_eq!(
        stores
            .queue_prompt_run(CHECK, "model", 5, 100, 3, 11)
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
            .queue_prompt_run(CHECK, "model", 5, 100, 3, 30)
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_saved_report_marks_the_run_running_and_a_restart_requeues_it() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .queue_prompt_run(OPTIMIZE, "owner", 5, 100, 3, 10)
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
        .queue_prompt_run(OPTIMIZE, "owner", 5, 100, 3, 10)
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
    let spend = stores.prompt_trial_spend(0).unwrap();
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0].cost_usd_micros, 800);
    assert_eq!(spend[0].calls, 4);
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
        let id = stores
            .queue_prompt_run(OPTIMIZE, "owner", 5, 100, 3, n)
            .unwrap()
            .unwrap();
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
}

#[test]
fn meta_values_are_replaced() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.prompt_meta("model").unwrap(), None);
    stores.set_prompt_meta("model", "a").unwrap();
    stores.set_prompt_meta("model", "b").unwrap();
    assert_eq!(stores.prompt_meta("model").unwrap().as_deref(), Some("b"));
}
