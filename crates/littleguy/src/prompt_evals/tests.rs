use std::sync::Mutex;

use littleguy_stores::skill_evals::TrialUsage as SkillUsage;

use super::*;
use crate::skill_evals::TrialResult;

/// Trials that answer "ok" when the overlay of the arm holds `good`, and
/// "no" when it does not.
#[derive(Default)]
pub(super) struct Fake {
    pub(super) good: String,
    /// A task that fails, whatever the overlay is.
    pub(super) hard: String,
    pub(super) seen: Mutex<Vec<(String, bool)>>,
}

impl Fake {
    pub(super) fn new(good: &str) -> Self {
        Self {
            good: good.to_owned(),
            hard: String::from("none"),
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl Trials for Fake {
    fn run<'a>(&'a self, spec: TrialSpec<'a>) -> BoxFuture<'a, TrialResult> {
        Box::pin(async move {
            let overlay = spec.overlay.unwrap_or_default();
            let failing = spec.task == self.hard;
            self.seen
                .lock()
                .unwrap()
                .push((spec.message_id.clone(), spec.trajectory));
            TrialResult {
                answer: String::from(if overlay.contains(&self.good) && !failing {
                    "ok"
                } else {
                    "no"
                }),
                status: 0,
                rounds: Some(1),
                tokens: Some(10),
                usage: vec![SkillUsage {
                    model: String::from("m"),
                    calls: 1,
                    input_tokens: 5,
                    output_tokens: 5,
                    cost_usd_micros: 100,
                    unpriced: 0,
                }],
                stale: false,
                trajectory: spec.trajectory.then(|| String::from(r#"{"steps": []}"#)),
                ..TrialResult::default()
            }
        })
    }
}

/// A model side with a fixed active overlay, diagnosis and edits.
pub(super) struct Mind {
    active: ProfileOverlay,
    diagnosis: String,
    edits: Vec<&'static str>,
    pub(super) briefs: Mutex<Vec<String>>,
    stored: Mutex<Vec<ProfileOverlay>>,
}

impl Mind {
    pub(super) fn new(active: &str, diagnosis: &str, edits: &[&'static str]) -> Self {
        Self {
            active: serde_json::from_str(active).unwrap(),
            diagnosis: diagnosis.to_owned(),
            edits: edits.to_vec(),
            briefs: Mutex::new(Vec::new()),
            stored: Mutex::new(Vec::new()),
        }
    }
}

impl Brain for Mind {
    fn active(&self) -> BoxFuture<'_, Result<ProfileOverlay>> {
        Box::pin(async move { Ok(self.active.clone()) })
    }

    fn chars(&self, overlay: &ProfileOverlay) -> u64 {
        overlay.system.as_deref().unwrap_or("config prompt").len() as u64
    }

    fn ask<'a>(&'a self, _system: &'a str, brief: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            self.briefs.lock().unwrap().push(brief.to_owned());
            Ok(self.diagnosis.clone())
        })
    }

    fn edit<'a>(
        &'a self,
        _base: &'a ProfileOverlay,
        evidence: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProfileOverlay>>> {
        Box::pin(async move {
            let n = {
                let mut briefs = self.briefs.lock().unwrap();
                briefs.push(evidence.to_owned());
                briefs.len() - 2
            };
            Ok(self
                .edits
                .get(n)
                .map(|text| serde_json::from_str(text).unwrap()))
        })
    }

    fn store<'a>(&'a self, overlay: &'a ProfileOverlay) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move {
            let mut stored = self.stored.lock().unwrap();
            stored.push(overlay.clone());
            Ok(stored.len() as u64 + 10)
        })
    }
}

pub(super) const RULE: &str = r#"Here: [{"label": "no ok", "cause": "It never says ok.", "kind": "rule", "trials": ["t1"]},
    {"label": "the date", "cause": "It lacks the date.", "kind": "knowledge"}]"#;

pub(super) fn settings() -> Settings {
    Settings {
        optimize: Some(OptimizeConfig::default()),
        evals: SkillEvalsConfig::default(),
        improve: SkillImproveConfig::default(),
        skills_dir: None,
        model: String::from("openrouter:a"),
        config: String::from("digest"),
    }
}

/// Case ids with the side `side`.
pub(super) fn ids(side: Side, n: usize) -> Vec<String> {
    (0..)
        .map(|i| format!("case-{i}"))
        .filter(|id| Side::of(id) == side)
        .take(n)
        .collect()
}

pub(super) fn add_cases(stores: &SqliteStores, train: usize, held_out: usize) {
    let all = ids(Side::Train, train)
        .into_iter()
        .chain(ids(Side::HeldOut, held_out));
    for id in all {
        stores
            .put_prompt_case(&PromptCase {
                side: Side::of(&id).label().to_owned(),
                task: format!("task of {id}"),
                checks: String::from(r#"[{"contains": "ok"}]"#),
                source: String::from("owner"),
                created_ms: 1,
                id,
            })
            .unwrap();
    }
}

fn now() -> i64 {
    1_000
}

pub(super) async fn drive(
    stores: &SqliteStores,
    settings: &Settings,
    brain: Option<&dyn Brain>,
    trials: &dyn Trials,
) -> PromptRun {
    let fixed = settings.clone();
    let fresh = move || fixed.clone();
    for _ in 0..10 {
        if pass(stores, settings, &fresh, brain, trials, now)
            .await
            .unwrap()
            == Pass::Idle
        {
            break;
        }
    }
    stores.prompt_runs(1).unwrap().remove(0)
}

pub(super) fn optimize(stores: &SqliteStores) -> i64 {
    queue(stores, &OptimizeConfig::default(), OPTIMIZE, OWNER, None, 1)
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn an_edit_that_fixes_the_cause_wins_and_waits_for_the_owner() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[r#"{"system": "Be kind. Say good."}"#],
    );
    let trials = Fake::new("good");
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &trials).await;
    assert_eq!(run.state, "gain", "{run:?}");
    assert_eq!(run.version, Some(11));
    let report: Report = serde_json::from_str(&run.report).unwrap();
    assert_eq!(report.winner.as_deref(), Some("c0"));
    assert_eq!(report.hypotheses.len(), 2);
    // The knowledge cause gets no edit.
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.base_train_mean, Some(0));
    assert_eq!(report.candidates[0].train_mean, Some(FULL));
    assert_eq!(report.held_out[0].fixed, 3);
    assert_eq!(report.held_out[0].broken, 0);
    let kept = mind.stored.lock().unwrap()[0].clone();
    assert_eq!(kept.system.as_deref(), Some("Be kind. Say good."));
    // 3 train cases x 5 for the base and the edit, then 3 held out x 5
    // for each.
    let trials_run = stores.prompt_trials(run.id).unwrap();
    assert_eq!(trials_run.len(), 15 * 4);
    assert!(
        trials_run.iter().all(|trial| trial.answer.is_none()),
        "the answers go when the run ends"
    );
}

#[tokio::test]
async fn the_diagnosis_never_reads_a_held_out_case() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[r#"{"system": "Say good."}"#],
    );
    let trials = Fake::new("good");
    optimize(&stores);
    drive(&stores, &settings(), Some(&mind), &trials).await;
    let briefs = mind.briefs.lock().unwrap().clone();
    for id in ids(Side::HeldOut, 3) {
        for brief in &briefs {
            assert!(!brief.contains(&format!("task of {id}")), "{brief}");
        }
    }
    assert!(briefs[0].contains("task of"), "{}", briefs[0]);
    assert!(briefs[0].contains("trajectory"), "{}", briefs[0]);
    // Only the base train trials keep a trajectory.
    let seen = trials.seen.lock().unwrap().clone();
    assert!(seen.iter().any(|(_, kept)| *kept));
    assert!(
        seen.iter()
            .filter(|(id, _)| !id.contains("-base-"))
            .all(|(_, kept)| !kept)
    );
}

#[tokio::test]
async fn an_edit_that_does_not_beat_the_base_is_screened_out() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    // The edit is longer and fixes nothing.
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[r#"{"system": "Be kind, and long winded."}"#],
    );
    let trials = Fake::new("good");
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &trials).await;
    assert_eq!(run.state, "no_gain");
    assert_eq!(
        run.note.as_deref(),
        Some("no edit beat the base on the train cases")
    );
    assert_eq!(mind.stored.lock().unwrap().len(), 0);
    // No held-out trial ran.
    let trials_run = stores.prompt_trials(run.id).unwrap();
    assert!(trials_run.iter().all(|trial| trial.side == "train"));
}

#[tokio::test]
async fn a_shorter_tie_is_a_trim() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    // Both arms fail alike, and the edit is under 90% of the base length.
    let mind = Mind::new(
        r#"{"system": "Be kind and warm and calm."}"#,
        RULE,
        &[r#"{"system": "Be kind."}"#],
    );
    let trials = Fake::new("good");
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &trials).await;
    assert_eq!(run.state, "trim", "{run:?}");
    assert_eq!(run.version, Some(11));
}

#[tokio::test]
async fn every_cause_of_knowledge_writes_no_edit() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        r#"[{"label": "the date", "cause": "It lacks the date.", "kind": "knowledge"}]"#,
        &[],
    );
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "no_gain");
    assert!(run.note.unwrap().contains("memory fact"));
}

#[tokio::test]
async fn a_base_that_passes_has_nothing_to_fix() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(r#"{"system": "good"}"#, RULE, &[]);
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "no_gain");
    assert_eq!(
        run.note.as_deref(),
        Some("every train trial passed: there is nothing to fix")
    );
    assert_eq!(mind.briefs.lock().unwrap().len(), 0, "no model call");
}

#[tokio::test]
async fn too_few_cases_end_the_run_unmeasured() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 2);
    let mind = Mind::new("{}", RULE, &[]);
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "unmeasured");
    assert!(run.note.unwrap().contains("It has 3 train and 2 held out"));
}

#[tokio::test]
async fn a_run_with_the_optimizer_off_or_no_refine_is_unmeasured() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    optimize(&stores);
    let run = drive(&stores, &settings(), None, &Fake::new("good")).await;
    assert!(run.note.unwrap().contains("[refine]"));
    let off = Settings {
        optimize: Some(OptimizeConfig {
            on: false,
            ..OptimizeConfig::default()
        }),
        ..settings()
    };
    optimize(&stores);
    let mind = Mind::new("{}", RULE, &[]);
    let run = drive(&stores, &off, Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.note.as_deref(), Some("the prompt optimizer is off"));
}

#[tokio::test]
async fn max_trials_bounds_a_run() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let capped = Settings {
        optimize: Some(OptimizeConfig {
            max_trials: Some(4),
            ..OptimizeConfig::default()
        }),
        ..settings()
    };
    let mind = Mind::new("{}", RULE, &[]);
    optimize(&stores);
    let run = drive(&stores, &capped, Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "unmeasured");
    assert_eq!(run.note.as_deref(), Some("the run reached max_trials (4)"));
    assert_eq!(stores.prompt_trials(run.id).unwrap().len(), 4);
}

#[tokio::test]
async fn a_model_change_measures_the_active_edit_again() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    // The first pass knows the model. Nothing waits.
    let mind = Mind::new(r#"{"system": "good"}"#, RULE, &[]);
    let trials = Fake::new("good");
    let first = settings();
    let fresh = move || settings();
    let idle = pass(&stores, &first, &fresh, Some(&mind), &trials, now).await;
    assert_eq!(idle.unwrap(), Pass::Idle);
    // On a new model, the active edit still beats the control.
    let next = Settings {
        model: String::from("openrouter:b"),
        ..settings()
    };
    let run = drive(&stores, &next, Some(&mind), &trials).await;
    assert_eq!(run.kind, CHECK);
    assert_eq!(run.reason, MODEL_CHANGED);
    assert_eq!(run.state, "gain");
    assert_eq!(run.note, None);
    assert!(
        mind.stored.lock().unwrap().is_empty(),
        "a check stores nothing"
    );
    // On a model where only the control passes, the run says so. The
    // control is `{}`: the active overlay with no prompt parts.
    let worse = Fake::new("{}");
    let third = Settings {
        model: String::from("openrouter:c"),
        ..settings()
    };
    let run = drive(&stores, &third, Some(&mind), &worse).await;
    assert_eq!(run.kind, CHECK);
    assert_eq!(
        run.note.as_deref(),
        Some("this prompt edit no longer helps on openrouter:c")
    );
}

#[tokio::test]
async fn a_check_with_no_prompt_edit_is_unmeasured() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    queue(
        &stores,
        &OptimizeConfig::default(),
        CHECK,
        MODEL_CHANGED,
        None,
        1,
    )
    .unwrap()
    .unwrap();
    let mind = Mind::new("{}", RULE, &[]);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.note.as_deref(), Some("no prompt edit is active"));
}

#[tokio::test]
async fn a_config_change_ends_the_run_at_the_next_pass() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new("{}", RULE, &[]);
    optimize(&stores);
    let before = settings();
    let changed = Settings {
        config: String::from("other"),
        ..settings()
    };
    let after = changed.clone();
    // The settings change before the first trial: the pass stops.
    let fresh = move || after.clone();
    let stopped = pass(
        &stores,
        &before,
        &fresh,
        Some(&mind),
        &Fake::new("good"),
        now,
    )
    .await;
    assert_eq!(stopped.unwrap(), Pass::Ended);
    let run = drive(&stores, &changed, Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "unmeasured");
    assert!(run.note.unwrap().contains("changed during the run"));
}

/// A build with `skill-improve` pinned the run, and a build without it
/// starts next. The run ends, and no trial reads its skill as a prompt.
#[cfg(not(feature = "skill-improve"))]
#[tokio::test]
async fn a_pinned_improve_run_ends_in_a_build_without_the_feature() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let report = Report {
        cases: vec![RunCase {
            id: String::from("c0"),
            side: Side::Train,
            task: String::from("Say it."),
            checks: vec![Check::Contains(String::from("good"))],
            quote: None,
            no_harm: false,
        }],
        ..Report::default()
    };
    let new = littleguy_stores::prompt_evals::NewRun {
        kind: IMPROVE,
        skill: Some("digest"),
        reason: OWNER,
        trials: 5,
        margin: 200,
        k: 4,
        key: None,
        report: &serde_json::to_string(&report).unwrap(),
    };
    let id = stores.queue_prompt_run(&new, 1).unwrap().unwrap();
    let mind = Mind::new("{}", RULE, &[]);
    let fresh = settings;
    let trials = Fake::new("good");
    pass(&stores, &settings(), &fresh, Some(&mind), &trials, now)
        .await
        .unwrap();
    let run = stores.prompt_run(id).unwrap().unwrap();
    assert_eq!(run.state, "unmeasured");
    assert!(run.note.unwrap().contains("`skill-improve`"));
    assert_eq!(stores.prompt_trials(id).unwrap(), Vec::new());
}

/// A settings change during the last held-out trial passes the check
/// before that trial. The run must not judge or store a winner then.
#[tokio::test]
async fn a_change_during_the_last_trial_stores_no_winner() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[r#"{"system": "Be kind. Say good."}"#],
    );
    optimize(&stores);
    let before = settings();
    let changed = Settings {
        model: String::from("openrouter:b"),
        ..settings()
    };
    // One read of the settings per trial and one for the edit: 60 trials,
    // then the read before the verdict sees the new model.
    let reads = AtomicUsize::new(0);
    let after = changed.clone();
    let fresh = move || {
        if reads.fetch_add(1, Ordering::SeqCst) < 61 {
            settings()
        } else {
            after.clone()
        }
    };
    let trials = Fake::new("good");
    let stopped = pass(&stores, &before, &fresh, Some(&mind), &trials, now).await;
    assert_eq!(stopped.unwrap(), Pass::Ended);
    let runs = stores.prompt_runs(5).unwrap();
    let optimize_run = runs.iter().find(|run| run.kind == OPTIMIZE).unwrap();
    assert!(optimize_run.is_open(), "{optimize_run:?}");
    assert_eq!(stores.prompt_trials(optimize_run.id).unwrap().len(), 60);
    assert!(
        mind.stored.lock().unwrap().is_empty(),
        "no winner is stored"
    );
    let fixed = changed.clone();
    let fresh = move || fixed.clone();
    pass(&stores, &changed, &fresh, Some(&mind), &trials, now)
        .await
        .unwrap();
    let ended = stores.prompt_run(optimize_run.id).unwrap().unwrap();
    assert_eq!(ended.state, "unmeasured");
    assert_eq!(ended.version, None);
    assert!(mind.stored.lock().unwrap().is_empty());
}

/// A skill that changes during a run would count as a prompt edit, so the
/// run ends.
#[tokio::test]
async fn a_skill_change_ends_the_run_at_the_next_pass() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new("{}", RULE, &[]);
    optimize(&stores);
    let dir = tempfile::tempdir().unwrap();
    let with_skills = Settings {
        skills_dir: Some(dir.path().to_path_buf()),
        ..settings()
    };
    // The first pass pins the run, then stops before its first trial.
    let stop = Settings {
        config: String::from("other"),
        ..with_skills.clone()
    };
    let fresh = move || stop.clone();
    let trials = Fake::new("good");
    pass(&stores, &with_skills, &fresh, Some(&mind), &trials, now)
        .await
        .unwrap();
    let skill = dir.path().join("deploy");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship the site.\n---\n1. Build.\n",
    )
    .unwrap();
    let run = drive(&stores, &with_skills, Some(&mind), &trials).await;
    assert_eq!(run.state, "unmeasured", "{run:?}");
    assert!(run.note.unwrap().contains("skills changed"));
}

#[tokio::test]
async fn kept_skill_cases_join_with_their_own_side() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 1, 0);
    let draft = stores
        .add_skill_draft(
            "k",
            "deploy",
            "Ship.",
            "1. Build.",
            littleguy_stores::skill_drafts::DraftEvals {
                null_hypothesis: "By hand.",
                evals: r#"[{"task":"Ship it.","checks":[{"contains":"done"}]}]"#,
            },
            10,
        )
        .unwrap();
    assert!(stores.accept_skill_draft(draft, 20).unwrap());
    let all = cases(&stores).unwrap();
    let skill = all.iter().find(|case| case.id == "skill:deploy:0").unwrap();
    assert_eq!(skill.task, "Ship it.");
    assert_eq!(skill.side, Side::of("skill:deploy:0").label());
    assert_eq!(skill.source, "skill deploy");
}

#[test]
fn hypotheses_come_from_the_first_array_and_stop_at_five() {
    let many: Vec<String> = (0..7)
        .map(|n| format!(r#"{{"label": "l{n}", "cause": "c", "kind": "format"}}"#))
        .collect();
    let answer = format!("Sure.\n[{}]\nDone.", many.join(","));
    assert_eq!(hypotheses(&answer).len(), MAX_HYPOTHESES);
    assert_eq!(hypotheses("no json").len(), 0);
    assert_eq!(hypotheses(r#"[{"label": "x", "kind": "mood"}]"#).len(), 0);
}

#[test]
fn a_long_text_keeps_its_head_and_tail() {
    let text = "a".repeat(10) + &"b".repeat(10);
    let clipped = clip(&text, 10);
    assert!(clipped.starts_with("aaaaa\n"));
    assert!(clipped.ends_with("\nbbbbb"));
    assert!(clipped.contains("10 characters cut"));
    assert_eq!(clip("short", 10), "short");
}

#[test]
fn the_train_view_holds_no_held_out_result() {
    let report = Report {
        held_out: vec![HeldOut {
            harmed: false,
            arm: String::from("c0"),
            verdict: String::from("gain"),
            fixed: 3,
            broken: 0,
            candidate_mean: Some(1000),
            base_mean: Some(0),
        }],
        winner: Some(String::from("c0")),
        base_train_mean: Some(400),
        ..Report::default()
    };
    let view = report.train_view().to_string();
    assert!(!view.contains("gain"), "{view}");
    assert!(!view.contains("winner"), "{view}");
    assert!(view.contains("400"), "{view}");
}

/// Queues a measure of `system`.
fn measure(stores: &SqliteStores, system: &str) -> i64 {
    queue_measure(stores, &OptimizeConfig::default(), system, None, 1)
        .unwrap()
        .unwrap()
}

/// The held-out cases judge the text of the owner. The run asks no model
/// for an edit, reads no train case and stores no version.
#[tokio::test]
async fn an_owner_edit_is_measured_on_the_held_out_cases_only() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 0, 3);
    let mind = Mind::new(r#"{"max_steps": 7}"#, RULE, &[]);
    measure(&stores, "Be good.");
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(
        (run.kind.as_str(), run.state.as_str()),
        (MEASURE, "gain"),
        "{run:?}"
    );
    assert_eq!((run.note, run.version), (None, None));
    assert!(mind.stored.lock().unwrap().is_empty(), "nothing is stored");
    assert!(mind.briefs.lock().unwrap().is_empty(), "no model is asked");
    let trials = stores.prompt_trials(run.id).unwrap();
    assert_eq!(trials.len(), 3 * 5 * 2);
    assert!(trials.iter().all(|trial| trial.side == "held_out"));
    let report: Report = serde_json::from_str(&run.report).unwrap();
    assert_eq!(report.owner_system, None, "the text is an arm now");
    assert_eq!(report.held_out[0].arm, EDIT);
    assert_eq!(report.held_out[0].fixed, 3);
    // Only the system prompt differs between the two arms.
    let edit: ProfileOverlay = serde_json::from_str(&report.candidates[0].text.overlay).unwrap();
    let base: ProfileOverlay = serde_json::from_str(&report.base.unwrap().overlay).unwrap();
    assert_eq!(edit.system.as_deref(), Some("Be good."));
    assert_eq!(base, mind.active);
    assert_eq!(
        ProfileOverlay {
            system: None,
            ..edit
        },
        base
    );
}

#[tokio::test]
async fn an_owner_edit_that_changes_no_answer_is_no_gain() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new("{}", RULE, &[]);
    measure(&stores, "Be kind to everybody.");
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!((run.state.as_str(), run.note), ("no_gain", None));
}

/// With a system prompt in the active version, the text of the config does
/// not run, so its edit changes nothing.
#[tokio::test]
async fn an_owner_edit_under_an_active_prompt_is_unmeasured() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(r#"{"system": "good"}"#, RULE, &[]);
    measure(&stores, "Be good.");
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "unmeasured");
    assert_eq!(run.note.as_deref(), Some(PROMPT_ACTIVE));
    assert_eq!(stores.prompt_trials(run.id).unwrap().len(), 0);
}

#[tokio::test]
async fn a_measure_with_too_few_held_out_cases_is_unmeasured() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 5, 2);
    measure(&stores, "Be good.");
    let mind = Mind::new("{}", RULE, &[]);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "unmeasured");
    assert!(run.note.unwrap().contains("3 held-out cases"));
}

#[tokio::test]
async fn a_diagnosis_retries_an_outage_but_ends_on_a_window_refusal() {
    use autumn_harvest_agent::ErrorKind;

    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let (mind, script) = crate::refine::tests::refine(&[]);
    let trials = Fake::new("good");
    let id = optimize(&stores);
    *script.failure.lock().unwrap() = Some(autumn_harvest_agent::AgentError::new(
        ErrorKind::Unavailable,
        "outage",
    ));
    assert!(
        pass(&stores, &settings(), &settings, Some(&mind), &trials, now)
            .await
            .is_err()
    );
    assert_eq!(stores.next_prompt_run().unwrap().unwrap().id, id);
    *script.failure.lock().unwrap() = Some(littleguy_models::windows::refusal(
        400,
        "context_length_exceeded private-detail",
        ErrorKind::Provider,
    ));
    let run = drive(&stores, &settings(), Some(&mind), &trials).await;
    assert_eq!(run.state, "unmeasured");
    let note = run.note.unwrap();
    assert!(note.contains("window_full"));
    assert!(!note.contains("private-detail"));
    assert_eq!(script.requests().len(), 2);
    assert!(stores.next_prompt_run().unwrap().is_none());
}
