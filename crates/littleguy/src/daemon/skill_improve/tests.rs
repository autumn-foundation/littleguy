use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ErrorKind,
};
use littleguy_core::skill_gate::Check;
use littleguy_core::{Config, MessageId, OwnerName, RefineConfig};
use littleguy_stores::prompt_evals::RunEnd;
use littleguy_stores::session_cases::NewSessionCase;

use super::*;
use crate::prompt_evals::{HeldOut, RunCase};

const UID: u32 = 1000;

/// A model that no request of this module calls.
#[derive(Debug)]
struct Silent;

impl AgentModel for Silent {
    fn chat<'a>(&'a self, _: &'a ChatRequest) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async { Err(AgentError::new(ErrorKind::Tool, "no call is due")) })
    }
}

/// A daemon with the kept skill `note`, and `real` cases from past
/// messages for each side.
fn open(dir: &Path, refine: bool, evals: bool, real: usize) -> Daemon {
    let mut config = Config::for_owner(OwnerName::new("mark").unwrap());
    config.refine = refine.then(RefineConfig::default);
    config.skills.evals.on = evals;
    let model: Arc<dyn AgentModel> = Arc::new(Silent);
    let skills = dir.join("skills");
    crate::skills::write(&skills, "note", "Writes notes.", "Be short.", "mark").unwrap();
    let mut daemon = Daemon::open(&dir.join("lg.db"), &config, model, UID, false)
        .unwrap()
        .with_skills_dir(skills);
    let stores = daemon.kit.stores().unwrap();
    for side in [Side::Train, Side::HeldOut] {
        let ids = (0..).map(|n| format!("cli-{n}"));
        for id in ids.filter(|id| Side::of(id) == side).take(real) {
            let case = NewSessionCase {
                message: MessageId::new(id.as_str()).unwrap(),
                next: MessageId::new(format!("{id}-next")).unwrap(),
                kind: Kind::Correction,
                task: format!("a note {id}"),
                checks: vec![Check::Contains(format!("fix-{id}"))],
                quote: Some(String::from("make it shorter")),
            };
            stores
                .join_session_case(CaseOf::Skill("note"), &case, 5)
                .unwrap();
        }
    }
    daemon
}

fn listed(daemon: &mut Daemon, name: Option<&str>) -> Result<(Vec<SkillImproveEntry>, usize)> {
    let name = name.map(str::to_owned);
    match daemon.improve_request(Request::SkillImprovements { name })? {
        Response::SkillImprovements { skills, runs } => Ok((skills, runs.len())),
        other => bail!("{other:?}"),
    }
}

fn start(daemon: &mut Daemon, key: Option<&str>) -> Result<i64> {
    let request = Request::ImproveSkill {
        name: String::from("note"),
        key: key.map(|key| MessageId::new(key).unwrap()),
    };
    match daemon.improve_request(request)? {
        Response::PromptRunQueued { id } => Ok(id),
        other => bail!("{other:?}"),
    }
}

fn refused(daemon: &mut Daemon) -> String {
    start(daemon, None).unwrap_err().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_reads_the_cost_and_starts_one_run_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true, true, 3);
    let (skills, runs) = listed(&mut daemon, None).unwrap();
    assert_eq!((skills.len(), runs), (1, 0));
    let skill = &skills[0];
    assert_eq!((skill.train, skill.held_out), (3, 3));
    assert_eq!(skill.new_corrections, 6);
    let text = crate::client_prompts::render_improvements(&skills, &[]);
    assert!(!text.contains("since the last run"), "{text}");
    // 5 trials of 3 train cases for the base and 4 edits, and of 3 held-out
    // cases for the base and 2 edits.
    assert_eq!(skill.trials, 5 * (3 * 5 + 3 * 3));
    assert_eq!(skill.blocked, None);

    let id = start(&mut daemon, Some("press")).unwrap();
    assert_eq!(start(&mut daemon, Some("press")).unwrap(), id, "a retry");
    assert_eq!(refused(&mut daemon), RUN_OPEN);
    let (skills, runs) = listed(&mut daemon, Some("note")).unwrap();
    assert_eq!(runs, 1);
    let Response::PromptCases { runs, .. } =
        daemon.prompt_request(Request::PromptCases).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(runs[0].skill.as_deref(), Some("note"));
    assert!(skills[0].has_run);
    assert_eq!(skills[0].blocked.as_deref(), Some(RUN_OPEN));
    assert_eq!(skills[0].new_corrections, 0, "they came before the run");
    let unknown = listed(&mut daemon, Some("other")).unwrap_err();
    assert!(unknown.to_string().contains("no kept skill"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_says_why_it_cannot_start() {
    for (refine, evals, real, why) in [
        (false, true, 3, "[refine]"),
        (true, false, 3, "[skills.evals]"),
        (true, true, 2, "This skill has 2 and 2."),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = open(dir.path(), refine, evals, real);
        let blocked = listed(&mut daemon, None).unwrap().0.remove(0).blocked;
        assert!(blocked.unwrap().contains(why), "{why}");
        assert!(refused(&mut daemon).contains(why), "{why}");
        let stores = daemon.kit.stores().unwrap();
        assert_eq!(stores.improve_runs(None, 9).unwrap().len(), 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_case_counts_the_runs_that_it_judged() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true, true, 3);
    let id = start(&mut daemon, None).unwrap();
    let case = |id: &str, side: Side| RunCase {
        id: id.to_owned(),
        side,
        task: String::new(),
        checks: Vec::new(),
        quote: None,
        no_harm: false,
    };
    let report = Report {
        cases: vec![
            case("session:2", Side::Train),
            case("session:4", Side::HeldOut),
            case("skill:note:0", Side::HeldOut),
        ],
        held_out: vec![HeldOut {
            arm: String::from("c0"),
            verdict: String::from("no_gain"),
            fixed: 0,
            broken: 0,
            candidate_mean: None,
            base_mean: None,
            harmed: false,
        }],
        ..Report::default()
    };
    let stores = daemon.kit.stores().unwrap();
    let report = serde_json::to_string(&report).unwrap();
    assert!(stores.save_prompt_run(id, &report).unwrap());
    let end = RunEnd {
        state: "no_gain",
        note: None,
        version: None,
    };
    assert!(stores.finish_prompt_run(id, end, 9).unwrap());
    let uses = listed(&mut daemon, None).unwrap().0.remove(0).uses;
    let case = SessionCaseId::new(4);
    assert_eq!(uses, vec![CaseUse { case, runs: 1 }]);
}
