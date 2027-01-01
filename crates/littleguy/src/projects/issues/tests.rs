//! The issue tools on a fake San Mateo remote that records each call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autumn_harvest_agent::{
    AgentError, BoxFuture, ErrorKind, RunId, Tool, ToolContext, ToolEffect,
};
use littleguy_core::{Project, ProjectsConfig};
use littleguy_tools::api::{ApiAnswer, ApiCall, ProviderApi};
use serde_json::{Value, json};

use super::{Action, is_label, is_title, labels_after, signed};
use crate::house_keys::scannable;
use crate::projects::{Dir, Projects, tools};

const TOKEN: &str = "zmcp.qa.0123456789abcdef";
pub const SECRET: &str = "sk-live-0123456789";

/// A remote that answers each call from its script, keyed by method and
/// path, and records each call.
#[derive(Debug, Default)]
pub struct Remote {
    calls: Mutex<Vec<ApiCall>>,
    script: Mutex<HashMap<(String, String), (u16, Value)>>,
}

impl Remote {
    pub fn answer(&self, method: &str, path: &str, status: u16, body: Value) {
        self.script
            .lock()
            .unwrap()
            .insert((method.to_owned(), path.to_owned()), (status, body));
    }

    pub fn calls(&self) -> Vec<ApiCall> {
        self.calls.lock().unwrap().clone()
    }

    pub fn writes(&self) -> Vec<ApiCall> {
        self.calls()
            .into_iter()
            .filter(|call| call.method != "GET")
            .collect()
    }
}

impl ProviderApi for Remote {
    fn send_with(
        &self,
        call: ApiCall,
        _reach: littleguy_core::grant_reach::Reach,
    ) -> BoxFuture<'_, Result<ApiAnswer, AgentError>> {
        let (status, body) = self
            .script
            .lock()
            .unwrap()
            .get(&(call.method.clone(), call.path.clone()))
            .cloned()
            .unwrap_or_else(|| (404, json!({"message": "Not Found"})));
        self.calls.lock().unwrap().push(call);
        Box::pin(async move {
            Ok(ApiAnswer {
                status,
                headers: Vec::new(),
                body: serde_json::to_vec(&body).unwrap(),
            })
        })
    }
}

pub struct Rig {
    pub api: Arc<Remote>,
    tools: Vec<Arc<dyn Tool>>,
}

pub fn rig() -> Rig {
    let config = ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: String::from("https://zerg.test/git"),
        agent: None,
        git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
        tools: littleguy_core::ProjectTools::Typed,
        projects: vec![Project {
            name: String::from("app"),
            integration: String::from("github"),
            repo: String::from("acme/app"),
            base: None,
            unattended: false,
            ready_prs: false,
            sprite: false,
        }],
    };
    let api = Arc::new(Remote::default());
    let projects = Projects::new(
        config,
        Dir::new(std::env::temp_dir().join("lg-issue-tests")),
        String::from(TOKEN),
        Arc::clone(&api) as Arc<dyn ProviderApi>,
        scannable([String::from(SECRET), String::from(TOKEN)]),
    )
    .unwrap();
    Rig {
        api,
        tools: tools(&Arc::new(projects)),
    }
}

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), String::from("c"))
}

impl Rig {
    async fn call(&self, name: &str, input: Value) -> Result<Value, AgentError> {
        let tool = self.tools.iter().find(|tool| tool.name() == name).unwrap();
        tool.execute(input, &ctx()).await
    }

    pub async fn ok(&self, name: &str, input: Value) -> Value {
        self.call(name, input)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// The text of a refusal. The call changed nothing, so its kind says so
    /// (ADR `a-refused-call-holds-nothing`).
    pub async fn refused(&self, name: &str, input: Value) -> String {
        self.failed(name, input, ErrorKind::Refused).await
    }

    /// The text of a failure that may have changed something.
    pub async fn unsure(&self, name: &str, input: Value) -> String {
        self.failed(name, input, ErrorKind::Tool).await
    }

    async fn failed(&self, name: &str, input: Value, kind: ErrorKind) -> String {
        let error = self.call(name, input).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{name}: {error}");
        error.to_string()
    }

    pub fn tool(&self, name: &str) -> &Arc<dyn Tool> {
        self.tools.iter().find(|tool| tool.name() == name).unwrap()
    }
}

fn issue(number: u64, labels: &[&str]) -> Value {
    json!({
        "number": number,
        "title": format!("Issue {number}"),
        "state": "open",
        "state_reason": null,
        "labels": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>(),
        "milestone": null,
        "user": {"login": "someone"},
        "comments": 1,
        "body": "It breaks.",
        "created_at": "2026-12-01T00:00:00Z",
        "updated_at": "2026-12-02T00:00:00Z",
        "html_url": format!("https://github.com/acme/app/issues/{number}"),
    })
}

fn body_of(call: &ApiCall) -> Value {
    serde_json::from_slice(&call.body).unwrap()
}

#[test]
fn the_issue_tools_declare_their_effects_and_labels() {
    let rig = rig();
    let read = rig.tool("read_issues");
    assert_eq!(read.effect(), ToolEffect::ReadOnly);
    assert!(read.labels().iter().any(|l| l == "untrusted_input"));
    let write = rig.tool("issues");
    assert_eq!(write.effect(), ToolEffect::External);
    assert!(write.labels().iter().any(|l| l == "untrusted_input"));
}

#[test]
fn an_action_is_one_of_three() {
    assert_eq!(Action::of("open"), Some(Action::Open));
    assert_eq!(Action::of("comment"), Some(Action::Comment));
    assert_eq!(Action::of("triage"), Some(Action::Triage));
    assert_eq!(Action::of("close"), None);
    assert_eq!(Action::of("delete"), None);
}

#[test]
fn a_title_is_one_short_line_and_a_label_has_no_control() {
    assert!(is_title("Login fails on an empty password"));
    assert!(!is_title(""));
    assert!(!is_title("   "));
    assert!(!is_title("two\nlines"));
    assert!(!is_title(&"a".repeat(257)));
    assert!(is_label("bug"));
    assert!(is_label("good first issue"));
    assert!(!is_label(""));
    assert!(!is_label("a\u{7}b"));
    assert!(!is_label(&"a".repeat(51)));
}

#[test]
fn a_signed_body_names_the_agent() {
    let body = signed("It breaks.\n\n", "qa");
    assert!(body.starts_with("It breaks.\n\n---\n"));
    assert!(body.ends_with("_Written by the littleguy agent `qa`._"));
}

#[test]
fn labels_after_a_triage_drop_then_add_once() {
    let current = vec![String::from("bug"), String::from("needs-triage")];
    let after = labels_after(
        &current,
        &[String::from("P1"), String::from("BUG")],
        &[String::from("Needs-Triage")],
    );
    assert_eq!(after, ["bug", "P1"]);
    assert_eq!(labels_after(&current, &[], &[]), current);
    assert_eq!(labels_after(&current, &[], &current), Vec::<String>::new());
}

#[tokio::test]
async fn the_list_leaves_out_pull_requests_and_pages() {
    let rig = rig();
    let mut pull = issue(3, &[]);
    pull["pull_request"] = json!({"url": "x"});
    rig.api.answer(
        "GET",
        "/repos/acme/app/issues",
        200,
        json!([issue(4, &["bug"]), pull, issue(2, &[])]),
    );
    let listed = rig
        .ok(
            "read_issues",
            json!({"project": "app", "labels": ["bug"], "state": "all", "page": 2}),
        )
        .await;
    let numbers: Vec<u64> = listed["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, [4, 2]);
    assert_eq!(listed["issues"][0]["labels"], json!(["bug"]));
    assert_eq!(listed["more"], false);
    let call = &rig.api.calls()[0];
    assert_eq!(call.integration, "github");
    let param = |name: &str| {
        call.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(param("labels").as_deref(), Some("bug"));
    assert_eq!(param("state").as_deref(), Some("all"));
    assert_eq!(param("page").as_deref(), Some("2"));
}

#[tokio::test]
async fn one_issue_comes_with_its_comments_and_no_house_key() {
    let rig = rig();
    let mut found = issue(9, &["bug"]);
    found["body"] = json!(format!("The log says {SECRET}."));
    rig.api
        .answer("GET", "/repos/acme/app/issues/9", 200, found);
    rig.api.answer(
        "GET",
        "/repos/acme/app/issues/9/comments",
        200,
        json!([{"user": {"login": "dev"}, "created_at": "t", "body": "Seen it too."}]),
    );
    let read = rig
        .ok("read_issues", json!({"project": "app", "number": 9}))
        .await;
    assert_eq!(read["number"], 9);
    assert_eq!(read["pull_request"], false);
    assert_eq!(read["comments"][0]["author"], "dev");
    assert_eq!(read["comments"][0]["body"], "Seen it too.");
    let body = read["body"].as_str().unwrap();
    assert!(!body.contains(SECRET), "{body}");
    assert!(body.contains("<secret>"));
}

#[tokio::test]
async fn the_labels_and_milestones_of_the_repository_read() {
    let rig = rig();
    rig.api.answer(
        "GET",
        "/repos/acme/app/labels",
        200,
        json!([{"name": "bug", "description": "Something is wrong"}]),
    );
    rig.api.answer(
        "GET",
        "/repos/acme/app/milestones",
        200,
        json!([{"number": 2, "title": "v1", "due_on": null, "open_issues": 3, "closed_issues": 1}]),
    );
    let labels = rig
        .ok("read_issues", json!({"project": "app", "view": "labels"}))
        .await;
    assert_eq!(labels["labels"][0]["name"], "bug");
    let milestones = rig
        .ok(
            "read_issues",
            json!({"project": "app", "view": "milestones"}),
        )
        .await;
    assert_eq!(milestones["milestones"][0]["number"], 2);
    let bad = rig
        .refused("read_issues", json!({"project": "app", "view": "pulls"}))
        .await;
    assert!(bad.contains("not a view"), "{bad}");
}

#[tokio::test]
async fn a_refused_read_says_why() {
    let rig = rig();
    rig.api.answer(
        "GET",
        "/repos/acme/app/issues",
        403,
        json!({"message": "repo_scope"}),
    );
    let why = rig.refused("read_issues", json!({"project": "app"})).await;
    assert!(why.contains("status 403"), "{why}");
    assert!(why.contains("repo_scope"), "{why}");
    let missing = rig.refused("read_issues", json!({"project": "nope"})).await;
    assert!(missing.contains("not a project"), "{missing}");
}

#[tokio::test]
async fn an_agent_opens_a_signed_issue() {
    let rig = rig();
    rig.api.answer(
        "POST",
        "/repos/acme/app/issues",
        201,
        json!({"number": 12, "html_url": "https://github.com/acme/app/issues/12", "labels": [{"name": "bug"}]}),
    );
    let opened = rig
        .ok(
            "issues",
            json!({
                "action": "open",
                "project": "app",
                "title": "Login fails on an empty password",
                "body": "Steps: submit the form empty. Expected: an error. Got: a 500.",
                "labels": ["bug"],
                "milestone": 2,
            }),
        )
        .await;
    assert_eq!(opened["number"], 12);
    assert_eq!(opened["url"], "https://github.com/acme/app/issues/12");
    let writes = rig.api.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].method, "POST");
    assert_eq!(writes[0].path, "/repos/acme/app/issues");
    let body = body_of(&writes[0]);
    assert_eq!(body["title"], "Login fails on an empty password");
    assert_eq!(body["labels"], json!(["bug"]));
    assert_eq!(body["milestone"], 2);
    assert!(
        body["body"]
            .as_str()
            .unwrap()
            .ends_with("_Written by the littleguy agent `qa`._")
    );
    let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 4, "only the fields zerg allows: {keys:?}");
}

#[tokio::test]
async fn an_issue_with_a_house_key_or_a_bad_title_is_refused() {
    let rig = rig();
    let open = |title: &str, body: &str| json!({"action": "open", "project": "app", "title": title, "body": body});
    // The refusals stay out of the assert messages: they derive from a
    // test key, and a message is a log.
    let secret = rig
        .refused("issues", open("Crash", &format!("The key is {SECRET}")))
        .await;
    assert!(secret.contains("house key"));
    let token = rig
        .refused("issues", open(&format!("Token {TOKEN}"), "x"))
        .await;
    assert!(token.contains("house key"));
    let lines = rig.refused("issues", open("two\nlines", "x")).await;
    assert!(lines.contains("one line"), "{lines}");
    let empty = rig.refused("issues", open("Crash", "  ")).await;
    assert!(empty.contains("empty"), "{empty}");
    let action = rig
        .refused("issues", json!({"action": "delete", "project": "app"}))
        .await;
    assert!(action.contains("not an action"), "{action}");
    assert_eq!(rig.api.writes(), Vec::<ApiCall>::new());
}

#[tokio::test]
async fn an_agent_comments_on_an_issue_and_never_on_a_pull() {
    let rig = rig();
    rig.api
        .answer("GET", "/repos/acme/app/issues/5", 200, issue(5, &[]));
    rig.api.answer(
        "POST",
        "/repos/acme/app/issues/5/comments",
        201,
        json!({"html_url": "https://github.com/acme/app/issues/5#issuecomment-1"}),
    );
    let done = rig
        .ok(
            "issues",
            json!({"action": "comment", "project": "app", "number": 5, "body": "Still fails on main."}),
        )
        .await;
    assert_eq!(done["number"], 5);
    let writes = rig.api.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].path, "/repos/acme/app/issues/5/comments");
    let body = body_of(&writes[0]);
    assert!(
        body["body"]
            .as_str()
            .unwrap()
            .starts_with("Still fails on main.")
    );
    let mut pull = issue(6, &[]);
    pull["pull_request"] = json!({"url": "x"});
    rig.api.answer("GET", "/repos/acme/app/issues/6", 200, pull);
    let refused = rig
        .refused(
            "issues",
            json!({"action": "comment", "project": "app", "number": 6, "body": "x"}),
        )
        .await;
    assert!(refused.contains("pull request"), "{refused}");
    assert_eq!(rig.api.writes().len(), 1, "no write to the pull");
}

#[tokio::test]
async fn a_triage_comments_then_patches_labels_milestone_and_state() {
    let rig = rig();
    rig.api.answer(
        "GET",
        "/repos/acme/app/issues/8",
        200,
        issue(8, &["needs-triage", "bug"]),
    );
    rig.api.answer(
        "POST",
        "/repos/acme/app/issues/8/comments",
        201,
        json!({"html_url": "https://github.com/acme/app/issues/8#issuecomment-2"}),
    );
    let mut after = issue(8, &["bug", "duplicate"]);
    after["state"] = json!("closed");
    after["state_reason"] = json!("not_planned");
    rig.api
        .answer("PATCH", "/repos/acme/app/issues/8", 200, after);
    let done = rig
        .ok(
            "issues",
            json!({
                "action": "triage",
                "project": "app",
                "number": 8,
                "add_labels": ["duplicate"],
                "remove_labels": ["needs-triage"],
                "milestone": 0,
                "state": "closed",
                "reason": "not_planned",
                "comment": "Same as #4.",
            }),
        )
        .await;
    assert_eq!(done["state"], "closed");
    assert_eq!(done["labels"], json!(["bug", "duplicate"]));
    assert_eq!(
        done["comment_url"],
        "https://github.com/acme/app/issues/8#issuecomment-2"
    );
    let writes = rig.api.writes();
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0].path, "/repos/acme/app/issues/8/comments");
    assert_eq!(writes[1].method, "PATCH");
    let patch = body_of(&writes[1]);
    assert_eq!(
        patch,
        json!({
            "labels": ["bug", "duplicate"],
            "milestone": null,
            "state": "closed",
            "state_reason": "not_planned",
        })
    );
}

#[tokio::test]
async fn a_triage_names_a_change_and_a_reason_needs_a_close() {
    let rig = rig();
    rig.api
        .answer("GET", "/repos/acme/app/issues/8", 200, issue(8, &[]));
    let nothing = rig
        .refused(
            "issues",
            json!({"action": "triage", "project": "app", "number": 8}),
        )
        .await;
    assert!(nothing.contains("name a change"), "{nothing}");
    let reason = rig
        .refused(
            "issues",
            json!({"action": "triage", "project": "app", "number": 8, "reason": "completed"}),
        )
        .await;
    assert!(reason.contains("with `state` closed"), "{reason}");
    let no_number = rig
        .refused(
            "issues",
            json!({"action": "triage", "project": "app", "state": "closed"}),
        )
        .await;
    assert!(no_number.contains("`number`"), "{no_number}");
    rig.api
        .answer("PATCH", "/repos/acme/app/issues/8", 200, issue(8, &[]));
    let reopened = rig
        .ok(
            "issues",
            json!({"action": "triage", "project": "app", "number": 8, "state": "open"}),
        )
        .await;
    assert_eq!(reopened["state"], "open");
    let writes = rig.api.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(body_of(&writes[0]), json!({"state": "open"}));
}

#[tokio::test]
async fn a_refused_write_says_why() {
    let rig = rig();
    rig.api.answer(
        "POST",
        "/repos/acme/app/issues",
        403,
        json!({"message": "repo_scope"}),
    );
    let why = rig
        .refused(
            "issues",
            json!({"action": "open", "project": "app", "title": "Crash", "body": "It crashes."}),
        )
        .await;
    assert!(why.contains("status 403"), "{why}");
    // A gateway that failed may have passed the call on.
    rig.api
        .answer("POST", "/repos/acme/app/issues", 502, json!({}));
    let lost = rig
        .unsure(
            "issues",
            json!({"action": "open", "project": "app", "title": "Crash", "body": "It crashes."}),
        )
        .await;
    assert!(lost.contains("status 502"), "{lost}");
}

/// A refused change is a refusal, but not after the comment of the same
/// call went out.
#[tokio::test]
async fn a_triage_that_already_commented_is_not_a_refusal() {
    let rig = rig();
    rig.api
        .answer("GET", "/repos/acme/app/issues/8", 200, issue(8, &[]));
    rig.api.answer(
        "PATCH",
        "/repos/acme/app/issues/8",
        422,
        json!({"message": "Validation Failed"}),
    );
    rig.api.answer(
        "POST",
        "/repos/acme/app/issues/8/comments",
        201,
        json!({"html_url": "https://github.com/acme/app/issues/8#1"}),
    );
    let mut input = json!({"action": "triage", "project": "app", "number": 8, "milestone": 99});
    let why = rig.refused("issues", input.clone()).await;
    assert!(why.contains("status 422"), "{why}");
    input["comment"] = json!("Moved.");
    let why = rig.unsure("issues", input).await;
    assert!(why.contains("the comment went out"), "{why}");
    assert!(why.contains("status 422"), "{why}");
}

/// Codex review on littleguy#440: a house key that straddles the cut of a
/// body, and a key in a label or a milestone title, never reach the model.
#[tokio::test]
async fn a_house_key_never_shows_in_a_cut_body_a_label_or_a_milestone() {
    let rig = rig();
    let mut found = issue(9, &[]);
    // The key starts 4 characters before the cut of 12,000.
    let body = format!(
        "{}{SECRET} tail",
        "x".repeat(super::MAX_ISSUE_BODY_CHARS - 4)
    );
    found["body"] = json!(body);
    found["labels"] = json!([{"name": format!("leak-{SECRET}")}]);
    found["milestone"] = json!({"number": 1, "title": format!("v1 {SECRET}")});
    rig.api
        .answer("GET", "/repos/acme/app/issues/9", 200, found);
    rig.api
        .answer("GET", "/repos/acme/app/issues/9/comments", 200, json!([]));
    let read = rig
        .ok("read_issues", json!({"project": "app", "number": 9}))
        .await;
    let text = read.to_string();
    let prefix = &SECRET[..4];
    assert!(!text.contains(SECRET));
    // Cut first, the body would keep the first 4 characters of the key.
    assert!(
        !read["body"]
            .as_str()
            .unwrap()
            .contains(&format!("{prefix}\n[cut"))
    );
    assert_eq!(read["labels"], json!(["leak-<secret>"]));
    assert_eq!(read["milestone"]["title"], "v1 <secret>");
    rig.api.answer(
        "GET",
        "/repos/acme/app/labels",
        200,
        json!([{"name": format!("x-{SECRET}"), "description": null}]),
    );
    let labels = rig
        .ok("read_issues", json!({"project": "app", "view": "labels"}))
        .await;
    assert_eq!(labels["labels"][0]["name"], "x-<secret>");
}
