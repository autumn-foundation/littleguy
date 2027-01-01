use std::sync::Mutex;

use autumn_harvest_agent::ProfileOverlay;
use littleguy_core::session_case::Kind as Said;
use littleguy_core::skill_gate::Check;
use littleguy_stores::prompt_evals::PromptTrial;
use littleguy_stores::session_cases::NewSessionCase;
use littleguy_stores::skill_evals::{Arm as EvalArm, LoadObservation};

use super::super::{Pass, pass};
use super::*;
use crate::skill_evals::{TrialResult, TrialSpec, Trials};

const NAME: &str = "release-note";

const BODY: &str = "Write a note.\n\n## Steps\n\nList the changes.\n\n## Style\n\nBe long.";

/// A change of one section that the fake trials reward.
const GOOD: &str = r#"{"change": "replace", "heading": "Style", "text": "Be GOOD."}"#;

const CAUSE: &str = r#"[{"label": "too long", "cause": "The style asks for a long note.",
    "kind": "rule", "trials": []}]"#;

/// Trials that answer a task right when the skill of their folder holds
/// "GOOD". A do-no-harm task goes wrong when it holds "BAD".
#[derive(Default)]
struct Fake {
    not_seen: bool,
    unseen_description: Option<&'static str>,
    ran: Mutex<Vec<String>>,
}

impl Trials for Fake {
    fn run<'a>(&'a self, spec: TrialSpec<'a>) -> BoxFuture<'a, TrialResult> {
        Box::pin(async move {
            assert_eq!(spec.target, Some(NAME));
            assert_eq!(spec.overlay, None);
            let skill = kept(Some(spec.skills), NAME).unwrap().unwrap();
            let text = format!("{}\n{}", skill.description, skill.body);
            let word = spec.task.rsplit(' ').next().unwrap_or_default();
            let right = if word == "harm" {
                !text.contains("BAD")
            } else {
                text.contains("GOOD")
            };
            self.ran.lock().unwrap().push(spec.message_id.clone());
            TrialResult {
                answer: if word != "harm" && text.contains("Always write fix-a1.") {
                    String::from("fix-a1")
                } else if right {
                    format!("fix-{word}")
                } else {
                    String::from("no")
                },
                trajectory: spec.trajectory.then(|| String::from("{}")),
                skill_load: Some(
                    if self.not_seen || self.unseen_description == Some(skill.description.as_str())
                    {
                        LoadObservation::NotSeen
                    } else {
                        LoadObservation::Succeeded
                    },
                ),
                ..TrialResult::default()
            }
        })
    }
}

/// A model with a script: the diagnosis, then the answers for the edits.
struct Mind {
    answers: Mutex<Vec<String>>,
    asked: Mutex<Vec<(String, String)>>,
}

impl Mind {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: Mutex::new(answers.iter().map(|text| (*text).to_owned()).collect()),
            asked: Mutex::default(),
        }
    }

    fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().unwrap().clone()
    }
}

impl Brain for Mind {
    fn active(&self) -> BoxFuture<'_, Result<ProfileOverlay>> {
        Box::pin(async { anyhow::bail!("an improve run reads no overlay") })
    }

    fn chars(&self, _overlay: &ProfileOverlay) -> u64 {
        0
    }

    fn ask<'a>(&'a self, system: &'a str, brief: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let question = (system.to_owned(), brief.to_owned());
            self.asked.lock().unwrap().push(question);
            let mut answers = self.answers.lock().unwrap();
            anyhow::ensure!(!answers.is_empty(), "the model failed");
            Ok(answers.remove(0))
        })
    }

    fn edit<'a>(
        &'a self,
        _base: &'a ProfileOverlay,
        _evidence: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProfileOverlay>>> {
        Box::pin(async { anyhow::bail!("an improve run edits no overlay") })
    }

    fn store<'a>(&'a self, _overlay: &'a ProfileOverlay) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async { anyhow::bail!("an improve run stores no overlay") })
    }
}

/// An agent with one kept skill, its cases and `real` cases from past
/// messages on each side.
struct Home {
    dir: tempfile::TempDir,
    stores: SqliteStores,
}

const DEFAULT_CHECKS: &str = r#"[{"contains": "fix-a1"}]"#;

impl Home {
    fn new(real: usize) -> Self {
        Self::with_checks(real, DEFAULT_CHECKS)
    }

    fn with_checks(real: usize, checks: &str) -> Self {
        Self::with_stores(real, checks, SqliteStores::open_in_memory().unwrap())
    }

    fn with_stores(real: usize, checks: &str, stores: SqliteStores) -> Self {
        let home = Self {
            dir: tempfile::tempdir().unwrap(),
            stores,
        };
        let evals = r#"[{"task": "a note a1", "checks": TRAIN_CHECKS},
            {"task": "do no harm", "checks": [{"contains": "fix-harm"}], "differs": "a poem"}]"#
            .replace("TRAIN_CHECKS", checks);
        let id = home
            .stores
            .add_shaped_skill_draft(
                "first",
                NAME,
                "Writes notes.",
                BODY,
                DraftEvals {
                    null_hypothesis: "I had no skill.",
                    evals: &evals,
                },
                DraftShape {
                    scope: littleguy_stores::skill_drafts::PROCEDURE,
                    ..DraftShape::NONE
                },
                1,
            )
            .unwrap();
        home.write(BODY, ASSISTANT);
        assert!(home.stores.accept_skill_draft(id, 2).unwrap());
        for side in [Side::Train, Side::HeldOut] {
            for id in super::super::tests::ids(side, real) {
                home.join(&id, side);
            }
        }
        home
    }

    fn write(&self, body: &str, author: &str) {
        crate::skills::write(self.dir.path(), NAME, "Writes notes.", body, author).unwrap();
    }

    fn join(&self, id: &str, side: Side) {
        self.join_checked(id, side, vec![Check::Contains(format!("fix-{id}"))]);
    }

    fn join_checked(&self, id: &str, side: Side, checks: Vec<Check>) {
        let case = NewSessionCase {
            message: MessageId::new(id).unwrap(),
            next: MessageId::new(format!("{id}-next")).unwrap(),
            kind: Said::Correction,
            task: format!("a note {id}"),
            checks,
            quote: Some(format!("make it shorter {id}")),
        };
        let joined = self
            .stores
            .join_session_case(CaseOf::Skill(NAME), &case, 3)
            .unwrap();
        assert_eq!(joined, Some(side));
    }

    fn settings(&self) -> Settings {
        Settings {
            skills_dir: Some(self.dir.path().to_path_buf()),
            model: String::from("offline:one"),
            config: String::from("digest"),
            ..Settings::default()
        }
    }

    fn queue(&self) -> Option<i64> {
        let (evals, improve) = Default::default();
        queue(&self.stores, &evals, &improve, NAME, None, 5).unwrap()
    }

    /// Queues a run and drives it to its end.
    async fn improve(&self, mind: &Mind, trials: &Fake) -> PromptRun {
        self.queue().unwrap();
        self.drive(mind, trials).await
    }

    async fn drive(&self, mind: &Mind, trials: &Fake) -> PromptRun {
        let settings = self.settings();
        let fresh = {
            let settings = settings.clone();
            move || settings.clone()
        };
        for _ in 0..5 {
            let done = pass(&self.stores, &settings, &fresh, Some(mind), trials, || {
                1_000
            });
            if done.await.unwrap() == Pass::Idle {
                break;
            }
        }
        self.stores.improve_runs(Some(NAME), 1).unwrap().remove(0)
    }

    /// Runs the eval task once, as after the draft of the run.
    async fn eval_pass(&self, config: &str, trials: &Fake) -> usize {
        let settings = crate::skill_evals::Settings {
            evals: SkillEvalsConfig {
                session_cases: 0,
                ..SkillEvalsConfig::default()
            },
            skills_dir: Some(self.dir.path().to_path_buf()),
            model: String::from("offline:one"),
            config: config.to_owned(),
            vet: crate::skill_evals::VetSettings::default(),
            work: crate::session_cases::Source::default(),
        };
        let fresh = {
            let settings = settings.clone();
            move || settings.clone()
        };
        let before = trials.ran.lock().unwrap().len();
        crate::skill_evals::pass(&self.stores, &settings, &fresh, trials, || 2_000)
            .await
            .unwrap();
        trials.ran.lock().unwrap().len() - before
    }
}

fn report_of(run: &PromptRun) -> Report {
    serde_json::from_str(&run.report).unwrap()
}

#[tokio::test]
async fn a_winner_becomes_a_draft_that_needs_no_second_eval() {
    let home = Home::new(3);
    let (mind, trials) = (Mind::new(&[CAUSE, GOOD]), Fake::default());
    let run = home.improve(&mind, &trials).await;
    assert_eq!((run.state.as_str(), run.note.as_deref()), ("gain", None));
    let draft = home.stores.skill_drafts().unwrap().remove(0);
    assert_eq!(run.version, u64::try_from(draft.id).ok());
    assert_eq!(draft.name, NAME);
    assert_eq!(draft.body, BODY.replace("Be long.", "Be GOOD."));
    assert_eq!(draft.description, "Writes notes.");
    assert_eq!(draft.scope, littleguy_stores::skill_drafts::PROCEDURE);
    assert!(draft.evals.contains("a poem"), "the kept cases stay");
    let why = &draft.null_hypothesis;
    assert!(why.contains("too long"), "{why}");
    assert!(why.contains("on 4 test cases"), "{why}");
    assert!(!why.contains("this agent only"), "{why}");
    // The kept skill changes at the accept only.
    let now = kept(Some(home.dir.path()), NAME).unwrap().unwrap();
    assert_eq!(now.body, BODY);

    assert_eq!(home.eval_pass("digest", &trials).await, 0, "no trial");
    let eval = home.stores.draft_eval_run(draft.id).unwrap().unwrap();
    assert_eq!(eval.state, "gain");
    assert_eq!(eval.note.as_deref(), Some("improve run 1 measured it"));
    assert_eq!(home.stores.eval_run_trials(eval.id).unwrap(), Vec::new());
}

#[tokio::test]
async fn a_draft_with_an_old_proof_or_another_text_gets_the_normal_evals() {
    let home = Home::new(3);
    let trials = Fake::default();
    home.improve(&Mind::new(&[CAUSE, GOOD]), &trials).await;
    assert!(home.eval_pass("another config", &trials).await > 0);
    let run = home.stores.eval_runs(1).unwrap().remove(0);
    let with = home.stores.eval_run_trials(run.id).unwrap();
    assert!(with.iter().any(|trial| trial.arm == EvalArm::With));

    // The assistant revises the draft that waits. The number stays, and
    // the text does not.
    let home = Home::new(3);
    home.improve(&Mind::new(&[CAUSE, GOOD]), &trials).await;
    let draft = home.stores.skill_drafts().unwrap().remove(0);
    let revised = home.stores.add_skill_draft(
        "another",
        NAME,
        "Writes notes.",
        "Be GOOD and quick.",
        DraftEvals {
            null_hypothesis: "x",
            evals: &draft.evals,
        },
        9,
    );
    assert_eq!(revised.unwrap(), draft.id);
    assert!(home.eval_pass("digest", &trials).await > 0);
}

#[tokio::test]
async fn a_run_needs_cases_from_past_messages_on_both_sides() {
    let home = Home::new(2);
    let mind = Mind::new(&[]);
    let run = home.improve(&mind, &Fake::default()).await;
    assert_eq!(run.state, "unmeasured");
    let note = run.note.unwrap();
    assert!(note.contains("This skill has 2 and 2."), "{note}");
    assert_eq!(mind.asked(), []);
    let blocked = |home: &Home, name| blocked(&home.stores, Some(home.dir.path()), name).unwrap();
    assert_eq!(blocked(&home, NAME), Some(note));
    assert_eq!(blocked(&Home::new(3), NAME), None);
    assert!(blocked(&home, "other").unwrap().contains("no kept skill"));
}

#[tokio::test]
async fn the_editor_never_reads_a_check_or_a_held_out_case() {
    let home = Home::new(3);
    let mind = Mind::new(&[CAUSE, GOOD]);
    home.improve(&mind, &Fake::default()).await;
    let asked = mind.asked();
    assert_eq!(asked.len(), 2);
    let (diagnosis, edit) = (&asked[0].1, &asked[1].1);
    assert_eq!(asked[1].0, EDIT_SYSTEM);
    assert!(diagnosis.contains("fix-a1"), "{diagnosis}");
    assert!(edit.contains("make it shorter"), "{edit}");
    assert!(edit.contains(r#"["","Steps","Style"]"#), "{edit}");
    assert!(!edit.contains("fix-"), "{edit}");
    for id in super::super::tests::ids(Side::HeldOut, 3) {
        assert!(!diagnosis.contains(&id) && !edit.contains(&id));
    }
}

#[tokio::test]
async fn an_edit_that_breaks_a_do_no_harm_case_never_wins() {
    let home = Home::new(3);
    let harmful = GOOD.replace("Be GOOD.", "Be GOOD and BAD.");
    let run = home
        .improve(&Mind::new(&[CAUSE, &harmful]), &Fake::default())
        .await;
    assert_eq!(run.state, "no_gain");
    assert_eq!(run.note.as_deref(), Some(super::super::HARMED));
    let judged = &report_of(&run).held_out[0];
    assert_eq!((judged.fixed, judged.broken, judged.harmed), (3, 1, true));
    assert_eq!(home.stores.skill_drafts().unwrap(), Vec::new());
}

#[tokio::test]
async fn trials_that_never_loaded_the_skill_change_its_description_only() {
    let home = Home::new(3);
    // The first answer changes the body, so the model is asked again.
    let mind = Mind::new(&[
        CAUSE,
        GOOD,
        r#"{"change": "description", "text": "GOOD for each release."}"#,
    ]);
    let trials = Fake {
        not_seen: true,
        ..Fake::default()
    };
    let run = home.improve(&mind, &trials).await;
    assert_eq!(run.state, "gain", "{run:?}");
    assert_eq!(report_of(&run).hypotheses[0].kind, Kind::Routing);
    let asked = mind.asked();
    assert_eq!(asked[1].0, ROUTE_SYSTEM);
    assert!(asked[2].1.contains("change the description only"));
    let draft = home.stores.skill_drafts().unwrap().remove(0);
    assert_eq!(draft.description, "GOOD for each release.");
    assert_eq!(draft.body, BODY);
}

#[tokio::test]
async fn two_answers_that_do_not_apply_drop_the_cause() {
    let home = Home::new(3);
    let lost = r#"{"change": "remove", "heading": "Nowhere"}"#;
    let run = home
        .improve(&Mind::new(&[CAUSE, "no", lost]), &Fake::default())
        .await;
    assert_eq!(run.state, "no_gain");
    let dropped = &report_of(&run).dropped[0];
    assert!(dropped.reason.contains("Nowhere"), "{dropped:?}");
}

#[tokio::test]
async fn a_draft_that_waits_is_never_written_over() {
    let home = Home::new(3);
    let wait = || {
        home.stores
            .add_skill_draft("mine", NAME, "Mine.", "My own text.", DraftEvals::NONE, 4)
            .unwrap()
    };
    let subject_store = |key: &str| {
        // A draft can come while the trials of a run go on.
        let settings = home.settings();
        let mind = Mind::new(&[]);
        let run = home.stores.improve_runs(None, 1).unwrap().remove(0);
        let report = pin(&home.stores, &settings, &run, Report::default());
        let report = report.unwrap().unwrap();
        wait();
        let skill = Skill::of(&home.stores, &settings, &mind, &run, &report).unwrap();
        skill.draft(&report.base.unwrap().overlay, key).unwrap()
    };
    home.queue().unwrap();
    let stored = subject_store("why");
    let Stored::Refused(why) = stored else {
        panic!("{stored:?}");
    };
    assert!(why.contains("waits for you"), "{why}");
    assert_eq!(home.stores.skill_drafts().unwrap()[0].body, "My own text.");
    // The run that starts after it does not start at all.
    let run = home.drive(&Mind::new(&[]), &Fake::default()).await;
    assert_eq!((run.state.as_str(), run.note), ("unmeasured", Some(why)));
}

#[tokio::test]
async fn the_draft_of_a_skill_from_elsewhere_says_so() {
    let home = Home::new(3);
    home.write(BODY, "zerg");
    let run = home
        .improve(&Mind::new(&[CAUSE, GOOD]), &Fake::default())
        .await;
    assert_eq!(run.state, "gain", "{run:?}");
    let draft = home.stores.skill_drafts().unwrap().remove(0);
    assert!(draft.null_hypothesis.contains("this agent only"));
}

#[tokio::test]
async fn a_later_run_reads_what_the_earlier_one_tried() {
    let home = Home::new(3);
    let no_help = GOOD.replace("GOOD", "quick and brief about each of the changes");
    let drop = r#"{"change": "drop", "reason": "it is not the style"}"#;
    let trials = Fake::default();
    home.improve(&Mind::new(&[CAUSE, &no_help, drop]), &trials)
        .await;
    let mind = Mind::new(&[CAUSE, drop]);
    home.improve(&mind, &trials).await;
    let asked = mind.asked();
    assert!(asked[0].1.contains("quick and brief"), "{}", asked[0].1);
    assert!(asked[0].1.contains("it is not the style"));
    assert!(!asked[0].1.contains("no_gain"));
}

#[tokio::test]
async fn one_run_of_a_skill_is_open_at_a_time() {
    let home = Home::new(3);
    assert_eq!(home.queue(), Some(1));
    assert_eq!(home.queue(), None);
    // A run on the prompt does not wait for it, and no list of the prompt
    // shows it.
    super::super::tests::optimize(&home.stores);
    assert_eq!(home.stores.prompt_runs(9).unwrap().len(), 1);
    assert_eq!(home.stores.improve_runs(None, 9).unwrap().len(), 1);
}

fn trial(load: Option<LoadObservation>) -> PromptTrial {
    PromptTrial {
        case_id: String::from("k0"),
        arm: String::from("base"),
        side: String::from("train"),
        round: 0,
        score: 0,
        status: 0,
        rounds: None,
        tokens: None,
        ms: 0,
        started_ms: 0,
        answer: None,
        trajectory: None,
        skill_load: load.map(|load| load.label().to_owned()),
    }
}

#[test]
fn only_successful_holdout_loads_on_either_compared_arm_count() {
    use super::super::loaded_on_holdout;

    let mut done = [
        trial(Some(LoadObservation::NotSeen)),
        trial(Some(LoadObservation::Succeeded)),
    ];
    done[0].side = Side::HeldOut.label().to_owned();
    done[0].arm = String::from("edit");
    assert!(!loaded_on_holdout(&done, "edit"), "training only");
    done[0].skill_load = Some(LoadObservation::Requested.label().to_owned());
    assert!(!loaded_on_holdout(&done, "edit"), "requested only");
    done[1].side = Side::HeldOut.label().to_owned();
    assert!(loaded_on_holdout(&done, "edit"), "base only");
    done[0].arm = String::from("base");
    done[1].arm = String::from("edit");
    assert!(loaded_on_holdout(&done, "edit"), "candidate only");
    done[1].status = 1;
    assert!(!loaded_on_holdout(&done, "edit"), "failed trial");
    done[1].status = 0;
    assert!(!loaded_on_holdout(&done, "other"), "unrelated candidate");
}

#[test]
fn the_kind_routing_comes_from_the_trials_and_not_from_the_model() {
    let (missed, loaded, unknown) = (
        trial(Some(LoadObservation::NotSeen)),
        trial(Some(LoadObservation::Succeeded)),
        trial(None),
    );
    let failed = [
        (String::from("t1"), &missed),
        (String::from("t2"), &loaded),
        (String::from("t3"), &missed),
        (String::from("t4"), &unknown),
    ];
    let kind = |said: Kind, trials: &[&str]| {
        let cause = super::super::Hypothesis {
            label: String::from("l"),
            cause: String::from("c"),
            kind: said,
            trials: trials.iter().map(|id| (*id).to_owned()).collect(),
        };
        super::super::routed(vec![cause], &failed)[0].kind
    };
    assert_eq!(kind(Kind::Rule, &["t1"]), Kind::Routing);
    assert_eq!(kind(Kind::Knowledge, &["t1", "t2", "t3"]), Kind::Routing);
    assert_eq!(kind(Kind::Rule, &["t1", "t2"]), Kind::Rule, "a half");
    assert_eq!(kind(Kind::Routing, &["t2"]), Kind::Rule);
    assert_eq!(kind(Kind::Format, &[]), Kind::Format, "two of four");
}

#[tokio::test]
async fn a_refused_skill_diagnosis_releases_the_waiting_prompt_run() {
    use super::super::tests::optimize;
    use autumn_harvest_agent::{AgentError, ErrorKind};

    let home = Home::new(3);
    let first = home.queue().unwrap();
    let next = optimize(&home.stores);
    let (mind, script) = crate::refine::tests::refine(&[]);
    *script.failure.lock().unwrap() = Some(AgentError::new(
        ErrorKind::Provider,
        "HTTP 400: bad request private-detail",
    ));
    let result = pass(
        &home.stores,
        &home.settings(),
        &|| home.settings(),
        Some(&mind),
        &Fake::default(),
        || 1_000,
    )
    .await
    .unwrap();
    assert_eq!(result, Pass::Ended);
    let run = home.stores.prompt_run(first).unwrap().unwrap();
    assert_eq!(run.state, "unmeasured");
    let note = run.note.unwrap();
    assert!(note.contains("diagnosis"));
    assert!(note.contains("Provider"));
    assert!(!note.contains("window_full"));
    assert!(!note.contains("private-detail"));
    assert_eq!(home.stores.next_prompt_run().unwrap().unwrap().id, next);
}

#[tokio::test]
async fn shared_author_checks_do_not_count_toward_the_minimum() {
    let home = Home::new(2);
    for (side, text) in [(Side::HeldOut, "fix-a1"), (Side::Train, " FIX-HARM ")] {
        let ids = super::super::tests::ids(side, 3);
        home.join_checked(
            &ids[2],
            side,
            vec![
                Check::Contains(format!("unique-{}", ids[2])),
                Check::Contains(text.to_owned()),
            ],
        );
    }
    let run = home.improve(&Mind::new(&[]), &Fake::default()).await;
    assert_eq!(run.state, "unmeasured");
    assert!(run.note.unwrap().contains("This skill has 2 and 2."));
    assert_eq!(
        home.stores
            .session_cases(CaseOf::Skill(NAME))
            .unwrap()
            .len(),
        6
    );
}

#[tokio::test]
async fn copying_an_author_check_cannot_win_a_held_out_case() {
    let home = Home::new(3);
    let ids = super::super::tests::ids(Side::HeldOut, 4);
    home.join_checked(
        &ids[3],
        Side::HeldOut,
        vec![Check::Contains(String::from("fix-a1"))],
    );
    let copy = GOOD.replace("Be GOOD.", "Always write fix-a1.");
    let run = home
        .improve(&Mind::new(&[CAUSE, &copy]), &Fake::default())
        .await;
    let report = report_of(&run);
    assert_eq!(report.cases.len(), 8);
    assert!(report.cases.iter().any(|case| case.task == "a note a1"));
    assert!(
        !report
            .cases
            .iter()
            .any(|case| case.task == format!("a note {}", ids[3]))
    );
    assert_eq!(run.state, "no_gain");
    assert_eq!(home.stores.skill_drafts().unwrap(), Vec::new());
}

#[tokio::test]
async fn a_pinned_run_with_a_shared_check_stops_before_trials() {
    let home = Home::new(3);
    let id = home.queue().unwrap();
    let run = home.stores.prompt_run(id).unwrap().unwrap();
    let mut report = super::super::pin(&home.stores, &home.settings(), &Mind::new(&[]), &run)
        .await
        .unwrap()
        .unwrap();
    report.cases[0]
        .checks
        .push(Check::Absent(String::from("FIX-HARM")));
    let saved = serde_json::to_string(&report).unwrap();
    assert!(home.stores.save_prompt_run(id, &saved).unwrap());
    let trials = Fake::default();
    let run = home.drive(&Mind::new(&[]), &trials).await;
    assert_eq!(run.state, "unmeasured");
    assert!(run.note.unwrap().contains("share a check text"));
    assert!(trials.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_authored_train_case_yields_to_a_guard() {
    let home = Home::with_checks(3, r#"[{"contains": "FIX-HARM"}, {"contains": "extra"}]"#);
    let ids = super::super::tests::ids(Side::HeldOut, 4);
    home.join_checked(
        &ids[3],
        Side::HeldOut,
        vec![Check::Contains(String::from("extra"))],
    );
    let trials = Fake::default();
    let run = home.improve(&Mind::new(&[CAUSE, GOOD]), &trials).await;
    let report = report_of(&run);
    assert_eq!(report.cases.len(), 8);
    assert!(report.cases[0].no_harm);
    assert!(
        report
            .cases
            .iter()
            .any(|case| case.task == format!("a note {}", ids[3]))
    );
    assert!(!trials.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_winner_with_a_shared_check_needs_normal_evals() {
    let source = Home::new(3);
    let trials = Fake::default();
    let run = source.improve(&Mind::new(&[CAUSE, GOOD]), &trials).await;
    let draft = source.stores.skill_drafts().unwrap().remove(0);
    let mut report = report_of(&run);
    let held = report
        .cases
        .iter_mut()
        .find(|c| c.side == Side::HeldOut && !c.no_harm)
        .unwrap();
    held.checks.push(Check::Absent(String::from("FIX-A1")));

    // Replay the winning report in a store without the clean original.
    let home = Home::new(3);
    let id = home.queue().unwrap();
    let saved = serde_json::to_string(&report).unwrap();
    assert!(home.stores.save_prompt_run(id, &saved).unwrap());
    let end = super::super::RunEnd {
        state: "gain",
        note: None,
        version: run.version,
    };
    assert!(home.stores.finish_prompt_run(id, end, 9).unwrap());
    home.stores
        .add_skill_draft(
            "winner",
            NAME,
            &draft.description,
            &draft.body,
            DraftEvals {
                null_hypothesis: &draft.null_hypothesis,
                evals: &draft.evals,
            },
            10,
        )
        .unwrap();
    assert!(home.eval_pass("digest", &trials).await > 0);
}

#[test]
fn same_side_matches_count_toward_the_minimum() {
    let home = Home::new(2);
    for (side, text) in [(Side::Train, "fix-a1"), (Side::HeldOut, "fix-harm")] {
        let ids = super::super::tests::ids(side, 3);
        home.join_checked(&ids[2], side, vec![Check::Contains(text.to_owned())]);
    }
    let selected = cases(&home.stores, NAME).unwrap();
    assert_eq!(selected.len(), 8);
    assert!(!shared_check(&selected));
    assert_eq!(too_few(&selected), None);
}

#[tokio::test]
async fn a_shorter_skill_that_loaded_can_still_win_on_a_tie() {
    let home = Home::new(3);
    let mind = Mind::new(&[CAUSE, r#"{"change":"remove","heading":"Style"}"#]);
    let run = home.improve(&mind, &Fake::default()).await;
    assert_eq!(run.state, "trim", "{run:?}");
    assert_eq!(home.stores.skill_drafts().unwrap().len(), 1);
}

#[tokio::test]
async fn an_old_trim_without_load_evidence_needs_normal_evals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let home = Home::with_stores(3, DEFAULT_CHECKS, SqliteStores::open(&path).unwrap());
    let mind = Mind::new(&[CAUSE, r#"{"change":"remove","heading":"Style"}"#]);
    let trials = Fake::default();
    let run = home.improve(&mind, &trials).await;
    assert_eq!(run.state, "trim");
    // Simulate a winner saved before trims required a successful load.
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE prompt_trials SET skill_load = NULL WHERE run = ?1",
            [run.id],
        )
        .unwrap();
    assert!(home.eval_pass("digest", &trials).await > 0);
}

#[tokio::test]
async fn a_shorter_description_can_win_when_only_the_edit_loaded() {
    let home = Home::new(3);
    let mind = Mind::new(&[CAUSE, r#"{"change":"description","text":"Note"}"#]);
    let trials = Fake {
        unseen_description: Some("Writes notes."),
        ..Fake::default()
    };
    let run = home.improve(&mind, &trials).await;
    assert_eq!(run.state, "trim", "{run:?}");
    assert_eq!(home.stores.skill_drafts().unwrap().len(), 1);
    assert_eq!(home.eval_pass("digest", &trials).await, 0);
}

#[tokio::test]
async fn a_shorter_description_alone_cannot_win_if_the_skill_never_loaded() {
    let home = Home::new(3);
    let mind = Mind::new(&[CAUSE, r#"{"change":"description","text":"Note"}"#]);
    let trials = Fake {
        not_seen: true,
        ..Fake::default()
    };
    let run = home.improve(&mind, &trials).await;
    assert_eq!(report_of(&run).held_out[0].verdict, "no_gain");
    assert_eq!(run.state, "no_gain");
    assert_eq!(home.stores.skill_drafts().unwrap(), Vec::new());
}
