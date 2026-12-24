use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ContentPart, StopReason,
    TokenUsage,
};
use littleguy_core::{Config, MessageId, OwnerName};
use littleguy_stores::prompt_evals::{CHECK, RunEnd};
use littleguy_stores::waiting::CouncilKinds;

use super::*;

const UID: u32 = 1000;

/// A model that drafts the same checks for any request.
#[derive(Debug)]
struct Drafter(&'static str);

/// The checks that [`Drafter`] drafts by default.
const DRAFTED: &str = r#"Checks: [{"contains": "tuesday"}, {"absent": "monday"}]"#;

impl AgentModel for Drafter {
    fn chat<'a>(
        &'a self,
        _request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from(self.0))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

fn open(dir: &Path, refine: bool) -> Daemon {
    open_with(dir, refine, DRAFTED)
}

fn open_with(dir: &Path, refine: bool, drafted: &'static str) -> Daemon {
    let mut config = Config::for_owner(OwnerName::new("mark").unwrap());
    config.refine = refine.then(RefineConfig::default);
    Daemon::open(
        &dir.join("lg.db"),
        &config,
        Arc::new(Drafter(drafted)),
        UID,
        false,
    )
    .unwrap()
}

async fn put(daemon: &mut Daemon, task: &str) -> Response {
    let request = Request::PromptCasePut {
        id: None,
        task: task.to_owned(),
        checks: vec![Check::Contains(String::from("ok"))],
    };
    daemon.handle_request(UID, request).await
}

fn error(response: &Response) -> &str {
    match response {
        Response::Error { message } => message,
        _ => panic!("expected an error"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cases_are_saved_listed_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let Response::PromptCases {
        cases, estimate, ..
    } = put(&mut daemon, "Say ok.").await
    else {
        panic!("expected the cases");
    };
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].side, Side::of(&cases[0].id).label());
    assert_eq!(cases[0].source, "owner");
    assert!(estimate.blocked.unwrap().contains("at least 3 train cases"));
    let id = cases[0].id.clone();
    // A second case made in the same millisecond gets another id.
    let Response::PromptCases { cases, .. } = put(&mut daemon, "Say ok again.").await else {
        panic!("expected the cases");
    };
    assert_eq!(cases.len(), 2);
    assert_ne!(cases[0].id, cases[1].id);
    let gone = daemon
        .handle_request(UID, Request::PromptCaseDelete { id: id.clone() })
        .await;
    let Response::PromptCases { cases, .. } = gone else {
        panic!("expected the cases");
    };
    assert_eq!(cases.len(), 1);
    let again = daemon
        .handle_request(UID, Request::PromptCaseDelete { id: id.clone() })
        .await;
    assert_eq!(error(&again), format!("no prompt case {id}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_case_with_no_check_or_of_a_skill_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let empty = Request::PromptCasePut {
        id: None,
        task: String::from("Say ok."),
        checks: Vec::new(),
    };
    let refused = daemon.handle_request(UID, empty).await;
    assert!(error(&refused).contains("checks"));
    let skill = Request::PromptCasePut {
        id: Some(String::from("skill:deploy:0")),
        task: String::from("Ship."),
        checks: vec![Check::Contains(String::from("done"))],
    };
    let refused = daemon.handle_request(UID, skill).await;
    assert!(error(&refused).contains("belongs to a skill"));
}

/// A case whose checks never pass together scores every answer alike.
/// The owner put and the model draft both refuse it, and neither stores it.
#[tokio::test(flavor = "multi_thread")]
async fn a_case_whose_checks_never_pass_together_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open_with(
        dir.path(),
        true,
        r#"[{"contains": "OK"}, {"absent": "ok"}]"#,
    );
    let put = Request::PromptCasePut {
        id: None,
        task: String::from("Reply OK"),
        checks: vec![
            Check::Contains(String::from("OK")),
            Check::Absent(String::from("k")),
        ],
    };
    let refused = daemon.handle_request(UID, put).await;
    assert_eq!(
        error(&refused),
        "the case: check 1 requires text forbidden by check 2, so no answer passes both"
    );
    let draft = Request::PromptCaseDraft {
        task: String::from("Reply OK"),
        reply: String::from("no"),
        why: None,
    };
    let refused = daemon.handle_request(UID, draft).await;
    assert!(error(&refused).contains("the draft is not a case: the case: check 1 requires text"));
    let stores = daemon.kit.stores().unwrap();
    assert_eq!(stores.prompt_cases().unwrap().len(), 0);
}

/// Puts 12 owner cases, enough for a run.
fn put_cases(stores: &SqliteStores) {
    for n in 0..12 {
        let id = format!("c{n}");
        stores
            .put_prompt_case(&PromptCase {
                side: Side::of(&id).label().to_owned(),
                id,
                task: format!("task {n}"),
                checks: String::from(r#"[{"contains": "ok"}]"#),
                source: String::from("owner"),
                created_ms: 1,
            })
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_starts_with_enough_cases_and_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let early = daemon
        .handle_request(UID, Request::PromptOptimize { key: None })
        .await;
    assert!(error(&early).contains("It has 0 train and 0 held out"));
    put_cases(&daemon.kit.stores().unwrap());
    let started = daemon
        .handle_request(UID, Request::PromptOptimize { key: None })
        .await;
    let Response::PromptRunQueued { id } = started else {
        panic!("expected a queued run");
    };
    let twice = daemon
        .handle_request(UID, Request::PromptOptimize { key: None })
        .await;
    assert!(error(&twice).contains("open already"));
    let shown = daemon.handle_request(UID, Request::PromptRun { id }).await;
    let Response::PromptRun { run, trials, .. } = shown else {
        panic!("expected the run");
    };
    assert_eq!(run.state, "queued");
    assert_eq!(run.kind, "optimize");
    assert_eq!(trials.len(), 0);
    let missing = daemon
        .handle_request(UID, Request::PromptRun { id: id + 1 })
        .await;
    assert_eq!(error(&missing), format!("no prompt run {}", id + 1));
}

/// Issue 313: a retry of a keyed request gets the first run while the run
/// is open and after the run ends. The retry skips the gate. It does not
/// clear the alert.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_queues_one_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let stores = daemon.kit.stores().unwrap();
    put_cases(&stores);
    let wake = |key: &str| Request::PromptOptimize {
        key: Some(MessageId::new(key).unwrap()),
    };
    let Response::PromptRunQueued { id } = daemon.handle_request(UID, wake("w-1")).await else {
        panic!("expected a queued run");
    };
    let again = daemon.handle_request(UID, wake("w-1")).await;
    assert_eq!(again, Response::PromptRunQueued { id });
    let other = daemon.handle_request(UID, wake("w-2")).await;
    assert!(error(&other).contains("open already"));
    let tap = daemon
        .handle_request(UID, Request::PromptOptimize { key: None })
        .await;
    assert!(error(&tap).contains("open already"));
    let end = RunEnd {
        state: "no_gain",
        note: None,
        version: None,
    };
    assert!(stores.finish_prompt_run(id, end, 2).unwrap());
    // A check that finds no gain raises the alert.
    let config = OptimizeConfig::default();
    let check = prompt_evals::queue(&stores, &config, CHECK, "model", None, 3);
    let check = check.unwrap().unwrap();
    assert!(stores.finish_prompt_run(check, end, 4).unwrap());
    let alerts = || stores.waiting(CouncilKinds::default()).unwrap().prompts;
    assert_eq!(alerts(), 1);
    for case in stores.prompt_cases().unwrap() {
        stores.delete_prompt_case(&case.id).unwrap();
    }
    let late = daemon.handle_request(UID, wake("w-1")).await;
    assert_eq!(
        late,
        Response::PromptRunQueued { id },
        "a retry skips the gate"
    );
    assert_eq!(alerts(), 1, "a retry keeps the alert");
    let fresh = daemon.handle_request(UID, wake("w-2")).await;
    assert!(
        error(&fresh).contains("It has 0 train"),
        "a new key passes the gate"
    );
    assert_eq!(stores.prompt_runs(10).unwrap().len(), 2);
    drop(stores);
    drop(daemon);
    // A retry skips the refine switch too.
    let mut daemon = open(dir.path(), false);
    let off = daemon.handle_request(UID, wake("w-1")).await;
    assert_eq!(off, Response::PromptRunQueued { id });
    let fresh = daemon.handle_request(UID, wake("w-3")).await;
    assert!(error(&fresh).contains("[refine]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_reply_drafts_a_case_that_is_not_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let request = Request::PromptCaseDraft {
        task: String::from("What day is the review?"),
        reply: String::from("Monday."),
        why: Some(String::from("It is Tuesday.")),
    };
    let drafted = daemon.handle_request(UID, request).await;
    assert_eq!(
        drafted,
        Response::PromptCaseDraft {
            task: String::from("What day is the review?"),
            checks: vec![
                Check::Contains(String::from("tuesday")),
                Check::Absent(String::from("monday")),
            ],
        }
    );
    let stores = daemon.kit.stores().unwrap();
    assert_eq!(stores.prompt_cases().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_refine_the_optimizer_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), false);
    let refused = daemon
        .handle_request(UID, Request::PromptOptimize { key: None })
        .await;
    assert!(error(&refused).contains("[refine]"));
    let draft = Request::PromptCaseDraft {
        task: String::from("t"),
        reply: String::from("r"),
        why: None,
    };
    let refused = daemon.handle_request(UID, draft).await;
    assert!(error(&refused).contains("[refine]"));
}

#[test]
fn drafted_checks_come_from_the_first_array() {
    assert_eq!(
        drafted_checks(r#"[{"contains": "a"}, {"mood": "b"}]"#),
        vec![Check::Contains(String::from("a"))]
    );
    assert_eq!(drafted_checks("none").len(), 0);
}

fn measure(system: &str, key: Option<&str>) -> Request {
    Request::PromptMeasure {
        system: system.to_owned(),
        key: key.map(|key| MessageId::new(key).unwrap()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_measure_starts_with_held_out_cases_and_a_new_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let early = daemon.handle_request(UID, measure("Be good.", None)).await;
    assert!(error(&early).contains("It has 0."));
    let stores = daemon.kit.stores().unwrap();
    put_cases(&stores);
    let Response::PromptCases { estimate, .. } =
        daemon.handle_request(UID, Request::PromptCases).await
    else {
        panic!("expected the cases");
    };
    assert_eq!(estimate.measure_blocked, None);
    assert_eq!(
        estimate.measure_trials,
        u64::from(estimate.held_out) * 2 * 5
    );
    let empty = daemon.handle_request(UID, measure(" \n", None)).await;
    assert!(error(&empty).contains("empty"));
    let long = "a ".repeat(40_000);
    let long = daemon.handle_request(UID, measure(&long, None)).await;
    assert!(error(&long).contains("over the cap"));
    let same = format!("{}\n", daemon.kit.config.system);
    let same = daemon.handle_request(UID, measure(&same, None)).await;
    assert!(error(&same).contains("runs already"));

    let first = daemon
        .handle_request(UID, measure("Be good.", Some("m-1")))
        .await;
    let Response::PromptRunQueued { id } = first else {
        panic!("expected a queued run");
    };
    let again = daemon
        .handle_request(UID, measure("Be good.", Some("m-1")))
        .await;
    assert_eq!(again, Response::PromptRunQueued { id });
    let other = daemon.handle_request(UID, measure("Be bad.", None)).await;
    assert!(error(&other).contains("open already"));
    let run = stores.prompt_run(id).unwrap().unwrap();
    assert_eq!(
        (run.kind.as_str(), run.reason.as_str()),
        ("measure", "owner")
    );
    assert!(run.report.contains("Be good."));
}

/// The measure of a draft says nothing about the active edit, so the alert
/// of that edit stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_measure_keeps_the_alert_and_needs_no_active_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true);
    let stores = daemon.kit.stores().unwrap();
    put_cases(&stores);
    let config = OptimizeConfig::default();
    let check = prompt_evals::queue(&stores, &config, CHECK, "model", None, 3);
    let end = RunEnd {
        state: "no_gain",
        note: None,
        version: None,
    };
    assert!(
        stores
            .finish_prompt_run(check.unwrap().unwrap(), end, 4)
            .unwrap()
    );
    let started = daemon.handle_request(UID, measure("Be good.", None)).await;
    let Response::PromptRunQueued { id } = started else {
        panic!("expected a queued run");
    };
    let alerts = || stores.waiting(CouncilKinds::default()).unwrap().prompts;
    assert_eq!(alerts(), 1);
    assert!(stores.finish_prompt_run(id, end, 5).unwrap());
    assert_eq!(alerts(), 1);

    let refine = daemon.refine.clone().unwrap();
    let version = refine
        .put(r#"{"system": "Be kind."}"#, "mark")
        .await
        .unwrap();
    refine.activate(version, None, "mark").await.unwrap();
    let refused = daemon.handle_request(UID, measure("Be good.", None)).await;
    assert_eq!(error(&refused), prompt_evals::PROMPT_ACTIVE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_measure_without_refine_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), false);
    let off = daemon.handle_request(UID, measure("Be good.", None)).await;
    assert!(error(&off).contains("[refine]"));
}
