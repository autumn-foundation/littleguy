use super::*;
use crate::skill_evals::Ending;

fn edit<'a>(key: &'a str, section: &'a str) -> NewEdit<'a> {
    NewEdit {
        key,
        section,
        body: "Run each check twice.",
        text: "# Metaskill\n",
        base: "m1",
        null_hypothesis: "Checks ran once.",
        evals: "[]",
        run_evals: r#"[{"task":"t","checks":[{"contains":"x"}]}]"#,
        at_ms: 10,
    }
}

#[test]
fn an_edit_queues_its_run_and_reads_its_verdict() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .add_metaskill_edit(&edit("k1", "Check the result"))
        .unwrap();
    let run = stores.next_eval_run().unwrap().unwrap();
    assert_eq!(run.subject, METASKILL);
    assert_eq!(run.draft, None);
    assert_eq!(edit_of_run(&run.name), Some(id));
    assert_eq!(run.evals, edit("k1", "x").run_evals);
    let found = stores.metaskill_edit(id).unwrap().unwrap();
    assert_eq!(found.status, WAITING);
    assert_eq!(found.run_state.as_deref(), Some("queued"));
    assert_eq!(
        stores.metaskill_edit_by_key("k1").unwrap().map(|e| e.id),
        Some(id)
    );
    assert!(stores.start_eval_run(run.id, 5, 50).unwrap());
    let ending = Ending {
        state: "gain",
        with_mean: Some(900),
        without_mean: Some(400),
        note: Some("fixed 1, broken 0, held 0 of 1 cases"),
    };
    assert!(stores.finish_eval_run(run.id, ending, 20).unwrap());
    let found = stores.metaskill_edit(id).unwrap().unwrap();
    assert_eq!(found.run_state.as_deref(), Some("gain"));
    assert_eq!(found.with_mean, Some(900));
    assert_eq!(
        found.note.as_deref(),
        Some("fixed 1, broken 0, held 0 of 1 cases")
    );
    assert_eq!(found.status, WAITING, "a gain waits for the owner");
}

#[test]
fn a_no_gain_marks_the_edit_and_the_owner_may_still_accept_it() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores
        .add_metaskill_edit(&edit("k1", "Check the result"))
        .unwrap();
    let run = stores.next_eval_run().unwrap().unwrap();
    assert!(stores.start_eval_run(run.id, 5, 50).unwrap());
    let ending = Ending {
        state: "no_gain",
        with_mean: Some(400),
        without_mean: Some(400),
        note: None,
    };
    assert!(stores.finish_eval_run(run.id, ending, 20).unwrap());
    assert_eq!(
        stores.metaskill_edit(id).unwrap().unwrap().status,
        "no_gain"
    );
    assert!(stores.decide_metaskill_edit(id, true, 30).unwrap());
    let found = stores.metaskill_edit(id).unwrap().unwrap();
    assert_eq!(found.status, "accepted");
    assert_eq!(found.decided_ms, Some(30));
    assert!(
        !stores.decide_metaskill_edit(id, false, 40).unwrap(),
        "a decided edit stays decided"
    );
}

#[test]
fn a_new_edit_of_a_section_replaces_the_waiting_one() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let first = stores
        .add_metaskill_edit(&edit("k1", "Check the result"))
        .unwrap();
    let other = stores
        .add_metaskill_edit(&edit("k2", "Repair once"))
        .unwrap();
    let second = stores
        .add_metaskill_edit(&edit("k3", "Check the result"))
        .unwrap();
    let status = |id| stores.metaskill_edit(id).unwrap().unwrap().status;
    assert_eq!(status(first), "replaced");
    assert_eq!(status(other), WAITING);
    assert_eq!(status(second), WAITING);
    let open: Vec<_> = stores
        .eval_runs(10)
        .unwrap()
        .into_iter()
        .filter(crate::skill_evals::EvalRun::is_open)
        .filter_map(|run| edit_of_run(&run.name))
        .collect();
    assert!(!open.contains(&first), "the run of a replaced edit ends");
    assert!(open.contains(&second));
}

#[test]
fn a_change_of_the_metaskill_stales_the_edits_of_the_old_one() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let old = stores
        .add_metaskill_edit(&edit("k1", "Check the result"))
        .unwrap();
    let new = stores
        .add_metaskill_edit(&NewEdit {
            base: "m2",
            ..edit("k2", "Repair once")
        })
        .unwrap();
    assert_eq!(stores.stale_metaskill_edits("m2", 50).unwrap(), 1);
    let status = |id| stores.metaskill_edit(id).unwrap().unwrap().status;
    assert_eq!(status(old), "stale");
    assert_eq!(status(new), WAITING);
    assert!(!stores.decide_metaskill_edit(old, true, 60).unwrap());
}

#[test]
fn the_log_keeps_the_edits_that_wait() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let waiting = stores
        .add_metaskill_edit(&edit("k0", "Repair once"))
        .unwrap();
    for n in 0..=MAX_EDITS {
        let key = format!("k{}", n + 1);
        let id = stores
            .add_metaskill_edit(&edit(&key, "Check the result"))
            .unwrap();
        stores.decide_metaskill_edit(id, false, 1).unwrap();
    }
    let kept = stores.metaskill_edits(1_000).unwrap();
    assert!(kept.iter().any(|e| e.id == waiting));
    // An add prunes, so the edit that the last decline ended still counts
    // until the next add.
    assert!(kept.len() <= usize::try_from(MAX_EDITS + 2).unwrap());
}

#[test]
fn a_run_name_is_never_a_skill_name() {
    assert_eq!(run_name(7), "metaskill:7");
    assert_eq!(edit_of_run("metaskill:7"), Some(7));
    assert_eq!(edit_of_run("triage-inbox"), None);
}

#[test]
fn a_no_gain_edit_is_replaced_and_staled_like_a_waiting_one() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let no_gain = |key| {
        let id = stores
            .add_metaskill_edit(&edit(key, "Check the result"))
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 50).unwrap());
        let ending = Ending {
            state: "no_gain",
            with_mean: None,
            without_mean: None,
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 20).unwrap());
        id
    };
    let old = no_gain("k1");
    let newer = stores
        .add_metaskill_edit(&edit("k2", "Check the result"))
        .unwrap();
    let status = |id| stores.metaskill_edit(id).unwrap().unwrap().status;
    assert_eq!(status(old), "replaced");
    assert!(!stores.decide_metaskill_edit(old, true, 30).unwrap());
    stores.decide_metaskill_edit(newer, false, 31).unwrap();
    let other = no_gain("k3");
    assert_eq!(stores.stale_metaskill_edits("m2", 40).unwrap(), 1);
    assert_eq!(status(other), "stale");
}
