//! `review_change` and its gate on the rig of the project tools: a bare
//! repository that stands in for the git proxy, and a scripted model.

use std::sync::Mutex;

use autumn_harvest_agent::{
    BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, ErrorKind, StopReason, TokenUsage,
};

use super::*;
use crate::projects::tests::{Rig, SECRET, rig_with};

type Answer = Box<dyn Fn(&ChatRequest) -> Result<Vec<ContentPart>, ErrorKind> + Send + Sync>;

/// A model that answers each request with a function of it.
struct Scripted {
    answer: Answer,
    seen: Mutex<Vec<ChatRequest>>,
}

impl Scripted {
    fn new(
        answer: impl Fn(&ChatRequest) -> Result<Vec<ContentPart>, ErrorKind> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            answer: Box::new(answer),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.seen.lock().unwrap().clone()
    }

    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl std::fmt::Debug for Scripted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scripted").finish_non_exhaustive()
    }
}

impl AgentModel for Scripted {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.seen.lock().unwrap().push(request.clone());
        let answer = (self.answer)(request);
        Box::pin(async move {
            answer
                .map(|content| ChatResponse {
                    content,
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::new(1, 1),
                })
                .map_err(|kind| AgentError::new(kind, "down"))
        })
    }
}

fn say(text: impl Into<String>) -> Vec<ContentPart> {
    vec![ContentPart::Text(text.into())]
}

/// The text of every part of `request`.
fn all_text(request: &ChatRequest) -> String {
    request
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .map(|part| match part {
            ContentPart::Text(text) => text.clone(),
            ContentPart::ToolResult { content, .. } => content.clone(),
            ContentPart::ToolCall { name, .. } => name.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

const NOTHING: &str = r#"{"findings": []}"#;

fn review_rig(model: &Arc<Scripted>) -> (Rig, Arc<SqliteStores>) {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let reviews = Reviews {
        stores: Arc::clone(&stores),
        model: Arc::clone(model) as Arc<dyn AgentModel>,
        find_eg: || None,
    };
    let rig = rig_with(
        false,
        &[
            ("AGENTS.md", "House rule: no unwrap."),
            ("docs/x.md", "x\n"),
        ],
        |config| config,
        move |projects| projects.with_reviews(reviews),
    );
    (rig, stores)
}

fn topic() -> Value {
    json!({"project": "app", "topic": "fix"})
}

fn pr() -> Value {
    json!({"project": "app", "topic": "fix", "title": "Fix it", "body": "Why."})
}

async fn push(rig: &Rig, text: &str) {
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("src/new.rs"), text).unwrap();
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "fix", "message": "Add new"}),
    )
    .await;
}

/// The next push of the same topic, on top of the last one.
async fn push_more(rig: &Rig, text: &str) {
    std::fs::write(rig.checkout().join("src/new.rs"), text).unwrap();
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "fix", "message": "More"}),
    )
    .await;
}

fn body_of(rig: &Rig) -> String {
    let body = rig
        .api
        .calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|call| call.method == "POST" && call.path.ends_with("/pulls"))
        .map(|call| call.body.clone())
        .unwrap();
    let sent: Value = serde_json::from_slice(&body).unwrap();
    sent["body"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_pr_waits_for_a_review_and_states_it() {
    let model = Scripted::new(|request| {
        let text = all_text(request);
        if text.contains("Your angle is safety") {
            Ok(say(
                r#"Here: {"findings": [{"severity": "high", "path": "src/new.rs", "line": 1,
                "title": "it panics on 0", "detail": "n / 0"},
                {"severity": "low", "path": "src/gone.rs", "title": "no such file", "detail": "x"}]}"#,
            ))
        } else {
            Ok(say(NOTHING))
        }
    });
    let (rig, _) = review_rig(&model);
    push(&rig, "fn n() {}\n").await;
    let refused = rig.refused("open_pr", pr()).await;
    assert!(refused.contains("Call review_change first"), "{refused}");

    let answer = rig.ok("review_change", topic()).await;
    assert_eq!(answer["round"], 1);
    assert_eq!(answer["rounds_left"], 2);
    assert_eq!(answer["reviewers"].as_array().unwrap().len(), 4);
    let findings = answer["reviewers"][2]["findings"].as_array().unwrap();
    // The finding on a file that does not exist is gone.
    assert_eq!(findings.len(), 1, "{answer}");
    assert_eq!(findings[0]["title"], "it panics on 0");
    assert_eq!(model.calls(), 4);

    rig.ok("open_pr", pr()).await;
    let body = body_of(&rig);
    assert!(body.starts_with("Why.\n\n"), "{body}");
    assert!(body.contains(stamp::MARK), "{body}");
    assert!(body.contains("**Risk: not measured**"), "{body}");
    assert!(
        body.contains("- high, safety: `it panics on 0` at `src/new.rs:1`"),
        "{body}"
    );
}

#[tokio::test]
async fn each_reviewer_starts_from_the_change_alone() {
    let model = Scripted::new(|_| Ok(say(NOTHING)));
    let (rig, _) = review_rig(&model);
    push(&rig, "fn n() {}\n").await;
    rig.ok("review_change", topic()).await;
    let seen = model.requests();
    let mut angles: Vec<String> = Vec::new();
    for request in &seen {
        assert_eq!(request.messages.len(), 2);
        assert_eq!(request.messages[0].role, ChatRole::System);
        let text = all_text(request);
        assert!(text.contains("+fn n() {}"), "{text}");
        assert!(text.contains("Add new"), "{text}");
        let fit = text.contains("Your angle is the fit");
        assert_eq!(text.contains("House rule: no unwrap."), fit);
        angles.push(
            text.lines()
                .find(|line| line.starts_with("Your angle"))
                .unwrap()
                .to_owned(),
        );
    }
    angles.sort();
    angles.dedup();
    assert_eq!(angles.len(), 4);
}

#[tokio::test]
async fn the_same_head_gets_the_same_review_back() {
    let model = Scripted::new(|_| Ok(say(NOTHING)));
    let (rig, stores) = review_rig(&model);
    push(&rig, "fn n() {}\n").await;
    let first = rig.ok("review_change", topic()).await;
    let again = rig.ok("review_change", topic()).await;
    assert_eq!(first, again);
    assert_eq!(model.calls(), 4);
    rig.ok("open_pr", pr()).await;
    // The PR closed the round, and its head stays reviewed.
    assert_eq!(
        stores.open_change_reviews("app", "lg/mark/fix").unwrap(),
        []
    );
    assert_eq!(rig.ok("review_change", topic()).await, first);
    assert_eq!(model.calls(), 4);
}

#[tokio::test]
async fn two_reviews_of_one_head_at_once_are_one_round() {
    let model = Scripted::new(|_| Ok(say(NOTHING)));
    let (rig, stores) = review_rig(&model);
    push(&rig, "fn n() {}\n").await;
    let (first, second) = tokio::join!(
        rig.ok("review_change", topic()),
        rig.ok("review_change", topic()),
    );
    assert_eq!(first, second);
    assert_eq!(first["round"], 1);
    assert_eq!(model.calls(), Angle::ALL.len());
    let rows = stores.open_change_reviews("app", "lg/mark/fix").unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn a_moved_branch_needs_a_new_round_until_the_last_one() {
    let model = Scripted::new(|_| Ok(say(NOTHING)));
    let (rig, _) = review_rig(&model);
    push(&rig, "fn n0() {}\n").await;
    for round in 1..=MAX_ROUNDS {
        let answer = rig.ok("review_change", topic()).await;
        assert_eq!(answer["round"], round);
        push_more(&rig, &format!("fn n{round}() {{}}\n")).await;
        if round < MAX_ROUNDS {
            let refused = rig.refused("open_pr", pr()).await;
            assert!(refused.contains("moved after its last review"), "{refused}");
        }
    }
    let refused = rig.refused("review_change", topic()).await;
    assert!(refused.contains("Open the PR now"), "{refused}");
    rig.ok("open_pr", pr()).await;
    let body = body_of(&rig);
    assert!(body.contains("is newer than this review"), "{body}");
}

#[tokio::test]
async fn a_dead_model_never_blocks_the_pr() {
    let model = Scripted::new(|_| Err(ErrorKind::Provider));
    let (rig, _) = review_rig(&model);
    push(&rig, "fn n() {}\n").await;
    let answer = rig.ok("review_change", topic()).await;
    assert!(
        answer["next"]
            .as_str()
            .unwrap()
            .contains("no reviewer answered"),
        "{answer}"
    );
    // A failed review runs again at the same head, as a new round.
    assert_eq!(rig.ok("review_change", topic()).await["round"], 2);
    rig.ok("open_pr", pr()).await;
    assert!(body_of(&rig).contains("**Review: none**"));
}

#[tokio::test]
async fn a_busy_provider_gets_another_try() {
    let tries = Mutex::new(0);
    let model = Scripted::new(move |_| {
        let mut tries = tries.lock().unwrap();
        *tries += 1;
        if *tries <= 4 {
            Err(ErrorKind::RateLimited)
        } else {
            Ok(say(NOTHING))
        }
    });
    let rig = ReadsRig::new();
    let brief = rig.reads().brief().await.unwrap();
    // The waits between the tries take no time. git needs the real clock, so
    // the pause comes after its last call.
    tokio::time::pause();
    let reads = rig.reads();
    let review = || reads.review(model.as_ref(), Angle::Correctness, &brief);
    let failed = review().await.failed.unwrap();
    assert!(failed.contains("down"), "{failed}");
    assert_eq!(model.calls(), 3);
    assert_eq!(review().await.failed, None);
}

/// A repository with one commit past its base, for the reads of a reviewer.
struct ReadsRig {
    _temp: tempfile::TempDir,
    git: super::super::git::Git,
    fork: String,
    head: String,
    secrets: Vec<String>,
}

impl ReadsRig {
    fn new() -> Self {
        use crate::projects::tests::sh_git;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        sh_git(dir, &["init", "-q"]);
        std::fs::write(dir.join("old.rs"), "fn old() {}\n").unwrap();
        sh_git(dir, &["add", "-A"]);
        sh_git(dir, &["commit", "-q", "-m", "seed"]);
        let fork = sh_git(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        std::fs::remove_file(dir.join("old.rs")).unwrap();
        let mut lines: Vec<String> = (1..=600).map(|n| format!("line {n}")).collect();
        lines.push(format!("key {SECRET}\n"));
        std::fs::write(dir.join("long.txt"), lines.join("\n")).unwrap();
        sh_git(dir, &["add", "-A"]);
        sh_git(dir, &["commit", "-q", "-m", "change"]);
        let head = sh_git(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        let git = super::super::git::Git::new(
            dir.to_path_buf(),
            dir.join(".git"),
            String::from("file:///none"),
            String::new(),
            "mark",
        );
        Self {
            _temp: temp,
            git,
            fork,
            head,
            secrets: vec![String::from(SECRET)],
        }
    }

    fn reads(&self) -> Reads<'_> {
        Reads {
            git: &self.git,
            secrets: &self.secrets,
            fork: &self.fork,
            head: &self.head,
        }
    }

    async fn report(&self, model: &dyn AgentModel) -> Report {
        let brief = self.reads().brief().await.unwrap();
        self.reads().review(model, Angle::Correctness, &brief).await
    }
}

fn call(id: usize, name: &str, arguments: Value) -> ContentPart {
    ContentPart::ToolCall {
        id: format!("c{id}"),
        name: name.to_owned(),
        arguments,
    }
}

/// The results of the last message of `request`.
fn results(request: &ChatRequest) -> Vec<String> {
    let last = request.messages.last().unwrap();
    assert_eq!(last.role, ChatRole::Tool);
    last.content
        .iter()
        .map(|part| match part {
            ContentPart::ToolResult { content, .. } => content.clone(),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn a_reviewer_reads_the_repository_and_never_a_key() {
    let model = Scripted::new(|request| {
        if request.messages.len() > 2 {
            return Ok(say(
                r#"{"findings": [{"severity": "low", "path": "old.rs", "title": "gone", "detail": "d"}]}"#,
            ));
        }
        Ok(vec![
            call(0, "read_file", json!({"path": "long.txt", "start": 599})),
            call(1, "read_file", json!({"path": "long.txt"})),
            call(2, "search", json!({"text": "line 42"})),
            call(3, "search", json!({"text": "not there"})),
            call(4, "file_diff", json!({"path": "old.rs"})),
            call(5, "read_file", json!({"path": "../../etc/passwd"})),
            call(6, "run", json!({})),
            call(
                7,
                "search",
                json!({"text": "line", "path": ":(top)long.txt"}),
            ),
            call(8, "search", json!({"text": "line 1"})),
        ])
    });
    let rig = ReadsRig::new();
    let report = rig.report(model.as_ref()).await;
    // A file that the change deletes is a place too.
    assert_eq!(report.findings.len(), 1, "{report:?}");
    let seen = model.requests();
    assert!(
        seen.iter()
            .all(|request| !all_text(request).contains(SECRET))
    );
    let got = results(&seen[1]);
    assert!(
        got[0].starts_with("599: line 599\n600: line 600\n601: key <secret>"),
        "{}",
        got[0]
    );
    assert!(
        got[1].contains("400: line 400\n[long.txt has 601 lines]"),
        "{}",
        got[1]
    );
    assert!(got[2].starts_with("long.txt:42:line 42"), "{}", got[2]);
    assert_eq!(got[3], "no match");
    assert!(got[4].contains("-fn old() {}"), "{}", got[4]);
    assert!(got[5].contains("is not a path"), "{}", got[5]);
    assert!(got[6].contains("no tool"), "{}", got[6]);
    assert_eq!(got[7], "no match");
    // One turn runs eight reads, and each call still has an answer.
    assert_eq!(got[8], "not read");
}

#[tokio::test]
async fn a_reviewer_that_reads_forever_ends() {
    let model = Scripted::new(|_| Ok(vec![call(0, "search", json!({"text": "line 1"}))]));
    let rig = ReadsRig::new();
    let report = rig.report(model.as_ref()).await;
    assert_eq!(
        report.failed.as_deref(),
        Some("it gave no list of findings")
    );
    assert!(model.calls() < 20);
    let seen = model.requests();
    assert!(results(seen.last().unwrap())[0].contains("Answer with the JSON object now"));
}

#[tokio::test]
async fn an_answer_with_no_list_is_asked_for_once_more() {
    let model = Scripted::new(|request| {
        if request.messages.len() == 2 {
            Ok(say("It looks fine {to me}."))
        } else {
            Ok(say(format!("```json\n{NOTHING}\n```")))
        }
    });
    let rig = ReadsRig::new();
    let report = rig.report(model.as_ref()).await;
    assert_eq!((report.failed, report.findings.len()), (None, 0));
    assert_eq!(model.calls(), 2);
}

#[tokio::test]
async fn the_owner_turns_the_review_off() {
    let model = Scripted::new(|_| Ok(say(NOTHING)));
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let reviews = Reviews {
        stores,
        model: Arc::clone(&model) as Arc<dyn AgentModel>,
        find_eg: || None,
    };
    let rig = rig_with(
        false,
        &[],
        |mut config| {
            config.review.on = false;
            config
        },
        move |projects| projects.with_reviews(reviews),
    );
    assert!(!rig.has("review_change"));
    push(&rig, "fn n() {}\n").await;
    rig.ok("open_pr", pr()).await;
    assert_eq!(body_of(&rig), "Why.");
}

#[tokio::test]
async fn a_branch_that_was_not_pushed_has_no_review() {
    let model = Scripted::new(|_| Ok(say(NOTHING)));
    let (rig, _) = review_rig(&model);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let refused = rig.refused("review_change", topic()).await;
    assert!(refused.contains("was not pushed"), "{refused}");
    assert_eq!(model.calls(), 0);
}
