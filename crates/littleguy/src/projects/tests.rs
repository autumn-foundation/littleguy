//! The project tools on a bare repository on disk, which stands in for
//! the git proxy, and a fake San Mateo remote that records each call.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use autumn_harvest_agent::{
    AgentError, BoxFuture, ErrorKind, RunId, Tool, ToolContext, ToolEffect,
};
use littleguy_core::{Project, ProjectsConfig};
use littleguy_tools::api::{ApiAnswer, ApiCall, ProviderApi};
use serde_json::{Value, json};

#[cfg(target_os = "linux")]
use super::{MAX_LISTED_FILES, cut};
use super::{
    MAX_NAME_CHARS, MAX_WHY_CHARS, Projects, agent_of_token, default_branch, is_topic,
    refusal_text, shown_name, tools,
};
use crate::house_keys::scannable;

const TOKEN: &str = "zmcp.mark.0123456789abcdef";
pub const SECRET: &str = "sk-live-0123456789";

/// A San Mateo remote that records each call. It answers a GET of a path
/// from its script, and each other call with a draft PR. A 302 has its body
/// as the link.
#[derive(Debug, Default)]
pub struct Remote {
    pub calls: Mutex<Vec<ApiCall>>,
    script: Mutex<std::collections::HashMap<String, (u16, Vec<u8>)>>,
}

impl Remote {
    /// Answers a GET of `path` with `status` and `body`.
    pub fn answer(&self, path: &str, status: u16, body: impl Into<Vec<u8>>) {
        self.script
            .lock()
            .unwrap()
            .insert(path.to_owned(), (status, body.into()));
    }
}

impl ProviderApi for Remote {
    fn send_with(
        &self,
        call: ApiCall,
        _reach: littleguy_core::grant_reach::Reach,
    ) -> BoxFuture<'_, Result<ApiAnswer, AgentError>> {
        // A page past the first has its own script entry, `<path>?page=N`.
        let paged = call
            .params
            .iter()
            .find(|(name, value)| name == "page" && value != "1")
            .map(|(_, page)| format!("{}?page={page}", call.path));
        // A write has its own script entry, `<method> <path>`.
        let write = format!("{} {}", call.method, call.path);
        let written = self.script.lock().unwrap().get(&write).cloned();
        let scripted = (call.method == "GET")
            .then(|| {
                let script = self.script.lock().unwrap();
                paged
                    .and_then(|key| script.get(&key).cloned())
                    .or_else(|| script.get(&call.path).cloned())
            })
            .flatten()
            .or(written);
        self.calls.lock().unwrap().push(call);
        let (status, body) = scripted.unwrap_or_else(|| {
            (
                201,
                serde_json::to_vec(
                    &json!({"number": 7, "html_url": "https://github.com/acme/app/pull/7"}),
                )
                .unwrap(),
            )
        });
        Box::pin(async move {
            let link = (status == 302).then(|| String::from_utf8_lossy(&body).into_owned());
            Ok(ApiAnswer {
                status,
                headers: link
                    .map(|link| (String::from("Location"), link))
                    .into_iter()
                    .collect(),
                body,
            })
        })
    }
}

pub struct Rig {
    _temp: tempfile::TempDir,
    pub remote: PathBuf,
    pub dir: PathBuf,
    pub api: Arc<Remote>,
    tools: Vec<Arc<dyn Tool>>,
    #[cfg_attr(
        not(any(
            feature = "mutants",
            feature = "house-rules",
            feature = "project-sprite",
            feature = "sandbox",
            feature = "subthreads"
        )),
        expect(
            dead_code,
            reason = "the tests of the mutant gate, the rules of a repository, code in a \
                      checkout and a side thread read it"
        )
    )]
    pub projects: Arc<Projects>,
}

/// Runs plain git in `dir`, for the setup of a test.
pub fn sh_git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// A bare repository `acme/app` with `src/lib.rs` and a workflow on
/// `main`, and the tools of the project `app` on it.
pub fn rig(ticks: bool) -> Rig {
    rig_with(ticks, &[], |config| config, |projects| projects)
}

/// [`rig`] with the files of `seed` on `main` too, the config after
/// `configure`, and the tools after `wrap`.
pub fn rig_with(
    ticks: bool,
    seed_files: &[(&str, &str)],
    configure: impl FnOnce(ProjectsConfig) -> ProjectsConfig,
    wrap: impl FnOnce(Projects) -> Projects,
) -> Rig {
    rig_in(
        tempfile::tempdir().unwrap(),
        ticks,
        seed_files,
        configure,
        wrap,
    )
}

/// [`rig_with`] with each folder in `temp`.
pub fn rig_in(
    temp: tempfile::TempDir,
    ticks: bool,
    seed_files: &[(&str, &str)],
    configure: impl FnOnce(ProjectsConfig) -> ProjectsConfig,
    wrap: impl FnOnce(Projects) -> Projects,
) -> Rig {
    let seed = temp.path().join("seed");
    std::fs::create_dir_all(seed.join("src")).unwrap();
    std::fs::create_dir_all(seed.join(".github/workflows")).unwrap();
    std::fs::write(seed.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    std::fs::write(seed.join(".github/workflows/ci.yml"), "on: push\n").unwrap();
    for (path, text) in seed_files {
        let path = seed.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    sh_git(&seed, &["init", "-q"]);
    sh_git(&seed, &["add", "-A"]);
    sh_git(&seed, &["commit", "-q", "-m", "seed"]);
    let remote = temp.path().join("proxy/github/acme/app.git");
    std::fs::create_dir_all(&remote).unwrap();
    sh_git(&remote, &["init", "-q", "--bare"]);
    sh_git(
        &seed,
        &[
            "push",
            "-q",
            remote.to_str().unwrap(),
            "HEAD:refs/heads/main",
        ],
    );
    let dir = temp.path().join("projects");
    let config = configure(ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: format!("file://{}", temp.path().join("proxy").display()),
        agent: None,
        git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
        tools: littleguy_core::ProjectTools::Typed,
        projects: vec![Project {
            name: String::from("app"),
            integration: String::from("github"),
            repo: String::from("acme/app"),
            base: None,
            unattended: ticks,
            ready_prs: false,
            sprite: false,
        }],
    });
    let api = Arc::new(Remote::default());
    let projects = Projects::new(
        config,
        crate::projects::Dir::new(dir.clone()),
        String::from(TOKEN),
        Arc::clone(&api) as Arc<dyn ProviderApi>,
        scannable([String::from(SECRET), String::from(TOKEN)]),
    )
    .unwrap();
    let projects = Arc::new(wrap(projects));
    let tools = tools(&projects);
    Rig {
        _temp: temp,
        remote,
        dir,
        api,
        tools,
        projects,
    }
}

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), String::from("c"))
}

impl Rig {
    pub async fn call(&self, name: &str, input: Value) -> Result<Value, AgentError> {
        let tool = self.tools.iter().find(|tool| tool.name() == name).unwrap();
        tool.execute(input, &ctx()).await
    }

    pub async fn ok(&self, name: &str, input: Value) -> Value {
        self.call(name, input)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// Whether the rig offers the tool `name`.
    pub fn has(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.name() == name)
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

    pub fn checkout(&self) -> PathBuf {
        self.dir.join("app")
    }

    fn remote_branch(&self, branch: &str) -> Option<String> {
        let output = std::process::Command::new("git")
            .args([
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(&self.remote)
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
    }

    /// Makes a push to `branch` fail after every check: git cannot write
    /// a ref while its lock file exists, and `ls-remote` does not list
    /// the lock file.
    fn lock_remote_branch(&self, branch: &str) {
        let lock = self.remote.join(format!("refs/heads/{branch}.lock"));
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(lock, "").unwrap();
    }

    pub fn remote_file(&self, branch: &str, path: &str) -> String {
        sh_git(&self.remote, &["show", &format!("{branch}:{path}")])
    }
}

#[test]
fn an_mcp_token_names_its_agent() {
    assert_eq!(agent_of_token(TOKEN).as_deref(), Some("mark"));
    assert_eq!(agent_of_token("zmcp.mark."), None);
    assert_eq!(agent_of_token("zmcp.Mark.x"), None);
    assert_eq!(agent_of_token("zboard.mark.x"), None);
    assert_eq!(agent_of_token("mark"), None);
}

/// Whether git takes `refname` as the name of a ref.
fn git_takes(refname: &str) -> bool {
    std::process::Command::new("git")
        .args(["check-ref-format", refname])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap()
        .success()
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// Each topic that `is_topic` takes makes a branch that git takes
    /// (issue 214). The kernel tests in `littleguy-core` hold the table.
    #[test]
    fn git_takes_the_branch_of_each_topic(
        parts in proptest::collection::vec(
            proptest::sample::select(vec!["a", "Z9", ".", "/", "-", "_", "lock", ".lock"]),
            1..8,
        )
    ) {
        let topic = parts.concat();
        if is_topic(&topic) {
            let refname = format!("refs/heads/lg/mark/{topic}");
            proptest::prop_assert!(git_takes(&refname), "{refname}");
        }
    }
}

#[test]
fn the_project_tools_declare_their_effects() {
    let rig = rig(false);
    let effect = |name: &str| {
        rig.tools
            .iter()
            .find(|tool| tool.name() == name)
            .unwrap()
            .effect()
    };
    assert_eq!(effect("project_status"), ToolEffect::ReadOnly);
    assert_eq!(effect("project_read"), ToolEffect::ReadOnly);
    assert_eq!(effect("project_sync"), ToolEffect::Write);
    assert_eq!(effect("project_edit"), ToolEffect::Write);
    assert_eq!(effect("project_drop"), ToolEffect::Write);
    assert_eq!(effect("propose_branch"), ToolEffect::External);
    assert_eq!(effect("open_pr"), ToolEffect::External);
    assert_eq!(effect("project_checks"), ToolEffect::ReadOnly);
}

#[tokio::test]
async fn an_agent_clones_edits_pushes_its_branch_and_opens_a_draft() {
    let rig = rig(false);
    let status = rig.ok("project_status", json!({})).await;
    assert_eq!(status["projects"][0]["checked_out"], false);
    let synced = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(synced["checked_out"], true);
    assert_eq!(synced["moved_to"], "refs/remotes/origin/main");
    // The git folder is outside the checkout.
    assert!(!rig.checkout().join(".git").exists());
    assert!(rig.dir.join(".git/app/HEAD").is_file());
    let top = rig.ok("project_read", json!({"project": "app"})).await;
    assert_eq!(top["entries"], json!([".github/", "src/"]));
    let file = rig
        .ok(
            "project_read",
            json!({"project": "app", "path": "src/lib.rs"}),
        )
        .await;
    assert_eq!(file["text"], "fn a() {}\nfn b() {}\n");
    let edited = rig
        .ok(
            "project_edit",
            json!({"project": "app", "edits": [
                {"path": "src/lib.rs", "old": "fn b() {}", "new": "fn b() -> u8 { 1 }"},
                {"path": "src/new.rs", "create": "pub fn c() {}\n"},
            ]}),
        )
        .await;
    assert_eq!(edited["files"], json!(["src/lib.rs", "src/new.rs"]));
    assert!(
        edited["diff"]
            .as_str()
            .unwrap()
            .contains("+fn b() -> u8 { 1 }")
    );
    let shown = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(shown["changed"].as_array().unwrap().len(), 2, "{shown}");
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "fix-b", "message": "Make b return one"}),
        )
        .await;
    assert_eq!(pushed["branch"], "lg/mark/fix-b");
    assert_eq!(pushed["files"], json!(["src/lib.rs", "src/new.rs"]));
    assert_eq!(pushed["files_total"], 2);
    assert_eq!(pushed["files_cut"], false);
    assert_eq!(
        rig.remote_branch("lg/mark/fix-b").as_deref(),
        pushed["commit"].as_str()
    );
    assert_eq!(
        rig.remote_file("lg/mark/fix-b", "src/new.rs"),
        "pub fn c() {}\n"
    );
    // The base stays where it was.
    assert!(rig.remote_file("main", "src/lib.rs").contains("fn b() {}"));
    let opened = rig
        .ok(
            "open_pr",
            json!({"project": "app", "topic": "fix-b", "title": "Make b return one", "body": "Tested by hand."}),
        )
        .await;
    assert_eq!(opened["url"], "https://github.com/acme/app/pull/7");
    let calls = rig.api.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].integration, "github");
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[0].path, "/repos/acme/app/pulls");
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["head"], "lg/mark/fix-b");
    assert_eq!(body["base"], "main");
    assert_eq!(body["draft"], true);
    assert_eq!(opened["draft"], true);
}

/// ADR `coding-in-a-project`: with `ready_prs`, a PR opens ready for review,
/// so a review bot that skips drafts starts by itself.
#[tokio::test]
async fn a_project_with_ready_prs_opens_its_prs_ready_for_review() {
    let rig = rig_with(
        false,
        &[],
        |mut config| {
            config.projects[0].ready_prs = true;
            config
        },
        |projects| projects,
    );
    let status = rig.ok("project_status", json!({})).await;
    assert_eq!(status["projects"][0]["ready_prs"], true);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["ready_prs"], true);
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "ready", "message": "Add c"}),
    )
    .await;
    let opened = rig
        .ok(
            "open_pr",
            json!({"project": "app", "topic": "ready", "title": "Add c", "body": "b"}),
        )
        .await;
    assert_eq!(opened["draft"], false);
    let calls = rig.api.calls.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["draft"], false);
}

/// zerg opens the PR of a coding session as the session has it, so the
/// answer of GitHub says if it is a draft.
#[tokio::test]
async fn a_pr_that_opened_ready_is_not_called_a_draft() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "own", "message": "Add c"}),
    )
    .await;
    rig.api.answer(
        "POST /repos/acme/app/pulls",
        201,
        serde_json::to_vec(&json!({"number": 8, "draft": false})).unwrap(),
    );
    let opened = rig
        .ok(
            "open_pr",
            json!({"project": "app", "topic": "own", "title": "Add c", "body": "b"}),
        )
        .await;
    assert_eq!(opened["draft"], false);
}

#[tokio::test]
async fn a_refused_pr_says_the_reason_of_github() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "again", "message": "Add c"}),
    )
    .await;
    rig.api.answer(
        "POST /repos/acme/app/pulls",
        422,
        serde_json::to_vec(&json!({
            "message": "Validation Failed",
            "errors": [{
                "resource": "PullRequest",
                "code": "custom",
                "message": format!(
                    "A pull request already exists for acme:lg/mark/again. {}{SECRET}",
                    "x".repeat(MAX_WHY_CHARS - 80)
                ),
            }],
        }))
        .unwrap(),
    );
    let why = rig
        .refused(
            "open_pr",
            json!({"project": "app", "topic": "again", "title": "Add c", "body": "b"}),
        )
        .await;
    assert!(why.contains("status 422: Validation Failed"), "{why}");
    assert!(why.contains("A pull request already exists"), "{why}");
    // The key straddles the cut, and no part of it is left.
    assert!(why.contains("xxx") && !why.contains("sk-"), "{why}");
    // A gateway that failed may have passed the call on.
    rig.api.answer("POST /repos/acme/app/pulls", 502, "{}");
    let lost = rig
        .unsure(
            "open_pr",
            json!({"project": "app", "topic": "again", "title": "Add c", "body": "b"}),
        )
        .await;
    assert!(lost.contains("status 502"), "{lost}");
}

#[test]
fn a_refusal_of_github_names_each_error() {
    let why = |body: &Value| refusal_text(&serde_json::to_vec(body).unwrap());
    // An error with no message names its field and its code.
    assert_eq!(
        why(&json!({
            "message": "Validation Failed",
            "errors": [{"resource": "PullRequest", "field": "head", "code": "invalid"}, "plain"],
        })),
        "Validation Failed: PullRequest head invalid; plain"
    );
    assert_eq!(why(&json!({"message": "Not Found"})), "Not Found");
    // An empty entry adds nothing, and a body with no JSON shows as it is.
    assert_eq!(why(&json!({"message": "No", "errors": [{}]})), "No");
    assert_eq!(refusal_text(b"bad gateway"), "bad gateway");
}

/// Renames the branch `main` of the remote to `name`. The HEAD of the
/// remote follows, so `name` is the default branch, and `main` is gone.
fn rename_default(rig: &Rig, name: &str) {
    sh_git(&rig.remote, &["branch", "-m", "main", name]);
}

#[tokio::test]
async fn a_project_with_no_base_follows_the_default_branch() {
    let rig = rig(false);
    rename_default(&rig, "trunk-dev");
    let synced = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(synced["moved_to"], "refs/remotes/origin/trunk-dev");
    assert_eq!(synced["base"], "trunk-dev");
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "t", "message": "Add c"}),
    )
    .await;
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["base"], "trunk-dev");
    assert_eq!(status["commits_past_base"], 1);
    rig.ok(
        "open_pr",
        json!({"project": "app", "topic": "t", "title": "Add c", "body": "Tested."}),
    )
    .await;
    let calls = rig.api.calls.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["base"], "trunk-dev");
}

#[tokio::test]
async fn a_sync_follows_a_renamed_default_branch_and_an_old_checkout() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    // An older lg recorded no default branch. Its base was `main`.
    let meta = rig.dir.join(".git/app");
    sh_git(&meta, &["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]);
    let old = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(old["base"], "main");
    rename_default(&rig, "release/next");
    let synced = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(synced["base"], "release/next");
    assert_eq!(synced["moved_to"], "refs/remotes/origin/release/next");
}

#[tokio::test]
async fn a_named_base_wins_over_the_default_branch() {
    let rig = rig_with(
        false,
        &[],
        |mut config| {
            config.projects[0].base = Some(String::from("stable"));
            config
        },
        |projects| projects,
    );
    sh_git(&rig.remote, &["branch", "stable", "main"]);
    let synced = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(synced["base"], "stable");
    assert_eq!(synced["moved_to"], "refs/remotes/origin/stable");
}

#[tokio::test]
async fn a_repository_with_no_default_branch_says_so() {
    let rig = rig(false);
    sh_git(&rig.remote, &["update-ref", "-d", "refs/heads/main"]);
    let refused = rig.refused("project_sync", json!({"project": "app"})).await;
    assert!(refused.contains("no default branch"), "{refused}");
    // The failed sync leaves a git folder, and no guess at the base.
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["base"], Value::Null);
}

#[test]
fn the_default_branch_is_the_target_of_head_alone() {
    let listed =
        "ref: refs/heads/x\trefs/remotes/up/HEAD\nref: refs/heads/trunk-dev\tHEAD\n0a\tHEAD\n";
    assert_eq!(default_branch(listed), Some("trunk-dev"));
    assert_eq!(default_branch("0a\tHEAD\n"), None);
    assert_eq!(default_branch(""), None);
}

#[tokio::test]
async fn a_second_push_adds_a_commit_and_a_sync_goes_on_with_the_topic() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let edit = |new: &str| json!({"project": "app", "edits": [{"path": "src/lib.rs", "old": "fn a() {}", "new": new}]});
    rig.ok("project_edit", edit("fn a() { 1; }")).await;
    let first = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "t", "message": "one"}),
        )
        .await;
    rig.ok("project_drop", json!({"project": "app"})).await;
    assert!(!rig.checkout().exists());
    let synced = rig
        .ok("project_sync", json!({"project": "app", "topic": "t"}))
        .await;
    assert_eq!(synced["moved_to"], "refs/remotes/origin/lg/mark/t");
    assert_eq!(synced["head"], first["commit"]);
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/lib.rs", "old": "fn a() { 1; }", "new": "fn a() { 2; }"}]}),
    )
    .await;
    let second = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "t", "message": "two  \n\n\n\nlast \t"}),
        )
        .await;
    assert_ne!(second["commit"], first["commit"]);
    // The message gets the clean-up of `git commit -m`.
    let body = sh_git(&rig.remote, &["log", "-1", "--format=%B", "lg/mark/t"]);
    assert_eq!(body, "two\n\nlast\n\n");
    let parent = sh_git(&rig.remote, &["rev-parse", "lg/mark/t^"]);
    assert_eq!(parent.trim(), first["commit"].as_str().unwrap());
    // A checkout at its base has nothing to push.
    rig.ok("project_sync", json!({"project": "app"})).await;
    let none = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "t2", "message": "x"}),
        )
        .await;
    assert!(none.contains("nothing to push"), "{none}");
}

#[tokio::test]
async fn a_bad_topic_is_refused_before_a_commit_and_the_retry_keeps_its_message() {
    // Issue 214.
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let head = rig.ok("project_status", json!({"project": "app"})).await["head"].clone();
    std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
    for topic in [".x", "x.", "a/.b"] {
        let refused = rig
            .refused(
                "propose_branch",
                json!({"project": "app", "topic": topic, "message": "first"}),
            )
            .await;
        assert!(refused.contains("is not a topic"), "{refused}");
    }
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["head"], head);
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "ok", "message": "second"}),
    )
    .await;
    let log = sh_git(&rig.remote, &["log", "--format=%s", "main..lg/mark/ok"]);
    assert_eq!(log, "second\n");
}

#[tokio::test]
async fn a_failed_push_commits_nothing_and_the_retry_keeps_its_message() {
    // Issue 214: a push can fail after the topic check. Here a lock file
    // on the remote stops the push of `b`.
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("one.txt"), "1\n").unwrap();
    let first = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "a", "message": "one"}),
        )
        .await;
    std::fs::write(rig.checkout().join("two.txt"), "2\n").unwrap();
    rig.lock_remote_branch("lg/mark/b");
    // A push that fails can still land, so the outcome is unknown.
    let failed = rig
        .unsure(
            "propose_branch",
            json!({"project": "app", "topic": "b", "message": "two"}),
        )
        .await;
    assert!(failed.contains("HEAD did not move"), "{failed}");
    assert!(rig.remote_branch("lg/mark/b").is_none());
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["head"], first["commit"]);
    assert_eq!(status["changed"], json!(["?? two.txt"]), "{status}");
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "c", "message": "three"}),
        )
        .await;
    let log = sh_git(&rig.remote, &["log", "--format=%s", "main..lg/mark/c"]);
    assert_eq!(log, "three\none\n");
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["head"], pushed["commit"]);
    assert_eq!(status["changed"], json!([]), "{status}");
}

#[tokio::test]
async fn a_push_with_no_new_change_says_that_it_did_not_use_the_message() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("one.txt"), "1\n").unwrap();
    let first = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "a", "message": "one"}),
        )
        .await;
    assert_eq!(first["note"], Value::Null, "{first}");
    let again = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "b", "message": "unused"}),
        )
        .await;
    assert_eq!(again["commit"], first["commit"]);
    assert!(
        again["note"].as_str().unwrap().contains("did not use"),
        "{again}"
    );
    assert_eq!(
        rig.remote_branch("lg/mark/b"),
        rig.remote_branch("lg/mark/a")
    );
    // A failed push with no new change leaves HEAD where it was.
    rig.lock_remote_branch("lg/mark/c");
    let refused = rig
        .unsure(
            "propose_branch",
            json!({"project": "app", "topic": "c", "message": "x"}),
        )
        .await;
    assert!(refused.contains("HEAD did not move"), "{refused}");
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["head"], first["commit"]);
}

#[tokio::test]
async fn a_commit_message_is_clean_text() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("one.txt"), "1\n").unwrap();
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "a", "message": "subject  \r\n\n\n\nbody\t\r\nend"}),
    )
    .await;
    let message = sh_git(&rig.remote, &["log", "--format=%B", "-1", "lg/mark/a"]);
    assert_eq!(message, "subject\n\nbody\nend\n\n");
}

#[tokio::test]
async fn a_sync_keeps_changes_unless_told_to_discard_them() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("src/lib.rs"), "changed\n").unwrap();
    let kept = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(kept["moved_to"], Value::Null);
    assert!(kept["note"].as_str().unwrap().contains("discard"));
    assert_eq!(
        std::fs::read_to_string(rig.checkout().join("src/lib.rs")).unwrap(),
        "changed\n"
    );
    let gone = rig
        .ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    assert_eq!(gone["changed"], json!([]));
    assert!(
        std::fs::read_to_string(rig.checkout().join("src/lib.rs"))
            .unwrap()
            .contains("fn b")
    );
    let missing = rig
        .ok("project_sync", json!({"project": "app", "topic": "never"}))
        .await;
    assert!(
        missing["note"]
            .as_str()
            .unwrap()
            .contains("does not exist yet")
    );
}

#[tokio::test]
async fn a_refusal_names_the_path_but_never_a_key() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    // The rig lists the token as a house key too.
    for key in [SECRET, TOKEN] {
        let file = rig.checkout().join(format!(".github/{key}.yml"));
        std::fs::write(&file, "").unwrap();
        let named = rig
            .refused(
                "propose_branch",
                json!({"project": "app", "topic": "ci", "message": "x"}),
            )
            .await;
        assert!(named.contains("`.github/<secret>.yml`"), "{named}");
        assert!(!named.contains(key), "{named}");
        std::fs::remove_file(file).unwrap();
    }
}

#[tokio::test]
async fn a_branch_never_changes_ci_or_holds_a_secret() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let edit = rig
        .refused(
            "project_edit",
            json!({"project": "app", "edits": [{"path": ".github/workflows/ci.yml", "old": "push", "new": "pull_request"}]}),
        )
        .await;
    assert!(edit.contains(".github/"), "{edit}");
    // Code in a run could still write there, so the push checks too.
    std::fs::write(
        rig.checkout().join(".github/workflows/ci.yml"),
        "on: [push, pull_request]\n",
    )
    .unwrap();
    let ci = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "ci", "message": "x"}),
        )
        .await;
    assert!(ci.contains("`.github/workflows/ci.yml`"), "{ci}");
    assert!(rig.remote_branch("lg/mark/ci").is_none());
    // A rename out of .github/ deletes the workflow, so it is refused too.
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    std::fs::rename(
        rig.checkout().join(".github/workflows/ci.yml"),
        rig.checkout().join("ci.yml"),
    )
    .unwrap();
    let renamed = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "ci", "message": "x"}),
        )
        .await;
    assert!(renamed.contains(".github/"), "{renamed}");
    assert!(rig.remote_branch("lg/mark/ci").is_none());
    // A topic names a published branch, so a key in it is refused.
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
    let topic = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": SECRET, "message": "x"}),
        )
        .await;
    assert!(topic.contains("house key"), "{topic}");
    assert!(rig.remote_branch(&format!("lg/mark/{SECRET}")).is_none());
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/key.rs", "create": format!("const K: &str = \"{SECRET}\";\n")}]}),
    )
    .await;
    let refusal = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "key", "message": "x"}),
        )
        .await;
    assert!(refusal.contains("house key"), "{refusal}");
    assert!(rig.remote_branch("lg/mark/key").is_none());
    // The scan reads every byte: a key past the cut of display output, a
    // key that two parts of the stream share, and the token that display
    // output redacts, are all found.
    let named = format!("{SECRET}.txt");
    for (file, tail) in [
        ("big.txt", SECRET),
        ("shared.txt", SECRET),
        ("token.txt", TOKEN),
        (named.as_str(), ""),
    ] {
        rig.ok("project_sync", json!({"project": "app", "discard": true}))
            .await;
        let filler = match file {
            "big.txt" => 5 * 1024 * 1024,
            "shared.txt" => 64 * 1024 - 5,
            _ => 0,
        };
        let text = format!("{}{tail}\n", "a".repeat(filler));
        std::fs::write(rig.checkout().join(file), text).unwrap();
        let refusal = rig
            .refused(
                "propose_branch",
                json!({"project": "app", "topic": "key", "message": "x"}),
            )
            .await;
        assert!(refusal.contains("house key"), "{file}: {refusal}");
        assert!(rig.remote_branch("lg/mark/key").is_none());
    }
    let draft = rig
        .refused(
            "open_pr",
            json!({"project": "app", "topic": "key", "title": "t", "body": "b"}),
        )
        .await;
    assert!(draft.contains("was not pushed"), "{draft}");
    assert!(rig.api.calls.lock().unwrap().is_empty());
}

/// Writes `count` empty files under `root`, and returns the length of
/// the shortest path. Each path is about 3,600 bytes long and starts with
/// `-`, so it sorts before `.github`. Only Linux takes paths this long.
#[cfg(target_os = "linux")]
fn long_names(root: &Path, count: usize) -> usize {
    let mut dir = root.to_path_buf();
    for level in 0..14 {
        dir.push(format!("-{level:02}{}", "d".repeat(240)));
    }
    std::fs::create_dir_all(&dir).unwrap();
    let mut shortest = usize::MAX;
    for n in 0..count {
        let file = dir.join(format!("{n:05}{}", "f".repeat(200)));
        std::fs::write(&file, "").unwrap();
        let path = file.strip_prefix(root).unwrap().as_os_str().len();
        shortest = shortest.min(path);
    }
    shortest
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_change_to_ci_past_the_output_cut_is_refused() {
    let rig = rig(false);
    // The long names go on `main`, and the checkout deletes them. A
    // deleted file has no blob to scan, so the test stays fast.
    let seed = rig.dir.with_file_name("big");
    sh_git(
        rig.dir.parent().unwrap(),
        &["clone", "-q", rig.remote.to_str().unwrap(), "big"],
    );
    let count = 5 * 1024 * 1024 / 3_000;
    let each = long_names(&seed, count);
    assert!(each * count > 5 * 1024 * 1024, "{each} * {count}");
    sh_git(&seed, &["add", "-A"]);
    sh_git(&seed, &["commit", "-q", "-m", "long names"]);
    sh_git(&seed, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let top = std::fs::read_dir(rig.checkout())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.file_name().unwrap().to_string_lossy().starts_with('-'))
        .unwrap();
    std::fs::remove_dir_all(top).unwrap();
    // The names sort before `.github/`, so in display output past 4 MiB
    // the workflow change is cut off.
    let ci = rig.checkout().join(".github/workflows/ci.yml");
    std::fs::write(&ci, "on: [push, pull_request]\n").unwrap();
    let refusal = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "big", "message": "x"}),
        )
        .await;
    assert!(
        refusal.contains("`.github/workflows/ci.yml`"),
        "{}",
        cut(&refusal, 300)
    );
    assert!(rig.remote_branch("lg/mark/big").is_none());
    // Without the workflow change, the push goes on, and the result lists
    // only the first names, each one short.
    std::fs::write(&ci, "on: push\n").unwrap();
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "big", "message": "x"}),
        )
        .await;
    assert!(rig.remote_branch("lg/mark/big").is_some());
    assert_eq!(pushed["files_total"], count);
    assert_eq!(pushed["files_cut"], true);
    assert_eq!(pushed["files"].as_array().unwrap().len(), MAX_LISTED_FILES);
    assert!(
        pushed.to_string().len() < 256 * 1024,
        "{}",
        pushed.to_string().len()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn the_scan_reads_the_blob_of_each_name() {
    use std::os::unix::ffi::OsStrExt;
    let rig = rig(false);
    // Git reads `:0:x` as stage 0 of `x`, and a lossy name as another
    // file. Each pair holds a clean file and a key under the odd name.
    let odd = std::ffi::OsStr::from_bytes(b"a\xff");
    let pairs = [
        (std::ffi::OsStr::new("x"), std::ffi::OsStr::new("0:x")),
        (std::ffi::OsStr::new("a\u{fffd}"), odd),
    ];
    for (clean, keyed) in pairs {
        rig.ok("project_sync", json!({"project": "app", "discard": true}))
            .await;
        std::fs::write(rig.checkout().join(clean), "clean\n").unwrap();
        std::fs::write(rig.checkout().join(keyed), format!("{SECRET}\n")).unwrap();
        let refusal = rig
            .refused(
                "propose_branch",
                json!({"project": "app", "topic": "odd", "message": "x"}),
            )
            .await;
        assert!(refusal.contains("house key"), "{keyed:?}: {refusal}");
        assert!(rig.remote_branch("lg/mark/odd").is_none());
    }
}

/// Runs plain git on the checkout of `rig`, past the checks of the tools.
fn local_git(rig: &Rig, args: &[&str]) -> String {
    let meta = rig.dir.join(".git/app");
    let checkout = rig.checkout();
    let mut all = vec![
        "--git-dir",
        meta.to_str().unwrap(),
        "--work-tree",
        checkout.to_str().unwrap(),
    ];
    all.extend(args);
    sh_git(&checkout, &all)
}

/// Commits every change of the checkout, past the checks of the tools.
fn local_commit(rig: &Rig, message: &str) -> String {
    local_git(rig, &["add", "-A"]);
    local_git(rig, &["commit", "-q", "--allow-empty", "-m", message]);
    local_git(rig, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// A push sends each commit past the fork point, so a key that a later
/// commit removes still reaches the remote (issue #453).
#[tokio::test]
async fn a_key_that_a_later_commit_removes_is_refused() {
    let named = format!("{SECRET}.txt");
    let in_message = format!("use {SECRET}");
    for (file, text, message) in [
        ("key.txt", SECRET, "add"),
        (named.as_str(), "clean", "add"),
        ("clean.txt", "clean", in_message.as_str()),
    ] {
        let rig = rig(false);
        rig.ok("project_sync", json!({"project": "app"})).await;
        std::fs::write(rig.checkout().join(file), text).unwrap();
        let bad = local_commit(&rig, message);
        std::fs::remove_file(rig.checkout().join(file)).unwrap();
        local_commit(&rig, "remove");
        // One push makes a new commit, and one sends HEAD as it is.
        for new_change in [true, false] {
            std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
            if !new_change {
                local_commit(&rig, "note");
            }
            let refusal = rig
                .refused(
                    "propose_branch",
                    json!({"project": "app", "topic": "key", "message": "x"}),
                )
                .await;
            assert!(refusal.contains("house key"), "{file}: {refusal}");
            assert!(refusal.contains(&bad), "{file}: {refusal}");
            assert!(!refusal.contains(SECRET), "{file}: {refusal}");
            assert!(rig.remote_branch("lg/mark/key").is_none());
        }
        // The way out that the refusal names works.
        rig.ok("project_sync", json!({"project": "app", "discard": true}))
            .await;
        std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
        rig.ok(
            "propose_branch",
            json!({"project": "app", "topic": "key", "message": "x"}),
        )
        .await;
    }
}

/// A merge of the base brings files that the remote has. Only what the
/// merge itself adds is new.
#[tokio::test]
async fn a_merge_is_checked_for_what_it_adds_and_not_for_the_base() {
    let rig = rig_with(
        false,
        &[("fixture.txt", SECRET)],
        |config| config,
        |projects| projects,
    );
    rig.ok("project_sync", json!({"project": "app"})).await;
    let base = local_git(&rig, &["rev-parse", "HEAD"]).trim().to_owned();
    // The history of the topic has another root, without the fixture.
    let blank = local_git(&rig, &["hash-object", "-t", "tree", "-w", "/dev/null"]);
    let root = local_git(&rig, &["commit-tree", blank.trim(), "-m", "root"]);
    let tree = format!("{base}^{{tree}}");
    let merge = local_git(
        &rig,
        &[
            "commit-tree",
            &tree,
            "-p",
            root.trim(),
            "-p",
            &base,
            "-m",
            "merge",
        ],
    );
    local_git(&rig, &["reset", "-q", "--hard", merge.trim()]);
    std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "merged", "message": "x"}),
    )
    .await;
    // The same merge with a key of its own is refused.
    local_git(&rig, &["reset", "-q", "--hard", merge.trim()]);
    std::fs::write(rig.checkout().join("own.txt"), SECRET).unwrap();
    local_git(&rig, &["add", "-A"]);
    local_git(&rig, &["commit", "-q", "--amend", "-m", "merge"]);
    std::fs::remove_file(rig.checkout().join("own.txt")).unwrap();
    std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
    let refusal = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "own", "message": "x"}),
        )
        .await;
    assert!(refusal.contains("house key"), "{refusal}");
    assert!(rig.remote_branch("lg/mark/own").is_none());
}

#[tokio::test]
async fn a_branch_never_holds_a_submodule_even_one_that_git_ignores() {
    let rig = rig(false);
    for path in [".github/sub", "lib"] {
        rig.ok("project_sync", json!({"project": "app", "discard": true}))
            .await;
        // Code in a run can make a repository and tell git to ignore it.
        let inner = rig.checkout().join(path);
        std::fs::create_dir_all(&inner).unwrap();
        sh_git(&inner, &["init", "-q"]);
        sh_git(&inner, &["commit", "-q", "--allow-empty", "-m", "inner"]);
        std::fs::write(
            rig.checkout().join(".gitmodules"),
            format!("[submodule \"s\"]\n\tpath = {path}\n\turl = ./s\n\tignore = all\n"),
        )
        .unwrap();
        let refusal = rig
            .refused(
                "propose_branch",
                json!({"project": "app", "topic": "sub", "message": "x"}),
            )
            .await;
        assert!(refusal.contains(&format!("`{path}`")), "{refusal}");
        assert!(rig.remote_branch("lg/mark/sub").is_none());
        std::fs::remove_dir_all(inner).unwrap();
    }
}

#[tokio::test]
async fn a_sync_refuses_when_git_cannot_read_the_status() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("note.txt"), "keep me\n").unwrap();
    // A bad index makes `git status` fail. The sync says so, and it does
    // not read the checkout as clean.
    std::fs::write(rig.dir.join(".git/app/index"), "not an index").unwrap();
    let refusal = rig.refused("project_sync", json!({"project": "app"})).await;
    assert!(refusal.contains("status"), "{refusal}");
    assert_eq!(
        std::fs::read_to_string(rig.checkout().join("note.txt")).unwrap(),
        "keep me\n"
    );
}

#[test]
fn a_shown_name_hides_a_key_that_holds_another_key() {
    let short = String::from("sk-live-0123456789");
    let long = format!("{short}-tail-abcdef");
    let config = ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: String::from("https://zerg.example.com/git"),
        agent: None,
        git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
        tools: littleguy_core::ProjectTools::Typed,
        projects: Vec::new(),
    };
    let projects = Projects::new(
        config,
        super::Dir::new(PathBuf::from("projects")),
        String::from(TOKEN),
        Arc::new(Remote::default()) as Arc<dyn ProviderApi>,
        scannable([short, long.clone()]),
    )
    .unwrap();
    let shown = shown_name(&projects, format!(".github/{long}").as_bytes());
    assert_eq!(shown, ".github/<secret>");
    // Two keys that overlap leave no part of either.
    let left = String::from("aaaaaaaa-11112222");
    let right = String::from("11112222-bbbbbbbb");
    let overlap = Projects::new(
        ProjectsConfig {
            mutants: littleguy_core::MutantsConfig::default(),
            review: littleguy_core::ReviewConfig::default(),
            dir: None,
            git_url: String::from("https://zerg.example.com/git"),
            agent: None,
            git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
            tools: littleguy_core::ProjectTools::Typed,
            projects: Vec::new(),
        },
        super::Dir::new(PathBuf::from("projects")),
        String::from(TOKEN),
        Arc::new(Remote::default()) as Arc<dyn ProviderApi>,
        scannable([left, right]),
    )
    .unwrap();
    let both = shown_name(&overlap, b"x/aaaaaaaa-11112222-bbbbbbbb/y");
    assert_eq!(both, "x/<secret>/y");
    // The token is not a house key here, but it is still hidden.
    let token = shown_name(&projects, format!(".github/{TOKEN}").as_bytes());
    assert_eq!(token, ".github/<secret>");
    let many = shown_name(&projects, "d".repeat(5_000).as_bytes());
    assert_eq!(many.chars().count(), MAX_NAME_CHARS + 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_read_stays_in_the_checkout() {
    let rig = rig(false);
    let early = rig
        .refused("project_read", json!({"project": "app", "path": "src"}))
        .await;
    assert!(early.contains("project_sync"), "{early}");
    rig.ok("project_sync", json!({"project": "app"})).await;
    let ci = rig
        .ok(
            "project_read",
            json!({"project": "app", "path": ".github/workflows/ci.yml"}),
        )
        .await;
    assert_eq!(ci["text"], "on: push\n");
    for path in ["../x", ".git/config", "src/../../x"] {
        let why = rig
            .refused("project_read", json!({"project": "app", "path": path}))
            .await;
        assert!(why.contains("not a path"), "{path}: {why}");
    }
    // A leading `/` still names a path of the checkout.
    let rooted = rig
        .refused(
            "project_read",
            json!({"project": "app", "path": "/etc/hostname"}),
        )
        .await;
    assert!(rooted.contains("No such file"), "{rooted}");
    std::os::unix::fs::symlink("/etc", rig.checkout().join("etc")).unwrap();
    let link = rig
        .refused(
            "project_read",
            json!({"project": "app", "path": "etc/hostname"}),
        )
        .await;
    assert!(link.contains("link"), "{link}");
    let other = rig.refused("project_sync", json!({"project": "web"})).await;
    assert!(other.contains("The projects: app"), "{other}");
}

#[cfg(unix)]
#[tokio::test]
async fn no_hook_and_no_checkout_git_file_reaches_the_daemon() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let marker = rig.dir.join("hook-ran");
    let hooks = rig.dir.join(".git/app/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in ["pre-commit", "pre-push", "post-commit"] {
        let path = hooks.join(hook);
        std::fs::write(&path, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    // A `.git` file in the checkout would point git elsewhere.
    std::fs::write(rig.checkout().join(".git"), "gitdir: /nowhere\n").unwrap();
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/lib.rs", "old": "fn a() {}", "new": "fn a() { }"}]}),
    )
    .await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "h", "message": "m"}),
    )
    .await;
    assert!(!marker.exists(), "a hook ran");
    assert!(rig.remote_branch("lg/mark/h").is_some());
}

#[test]
fn the_folder_set_after_the_tools_is_the_folder_they_use() {
    let config = ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: String::from("https://zerg.example.com/git"),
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
    let dir = super::Dir::new(PathBuf::from("projects"));
    let projects = Projects::new(
        config,
        dir.clone(),
        String::from(TOKEN),
        Arc::new(Remote::default()) as Arc<dyn ProviderApi>,
        Vec::new(),
    )
    .unwrap();
    let project = projects.config.projects[0].clone();
    // A relative folder starts at the folder of the daemon, not inside
    // the checkout where git runs.
    let git = projects.git(&project);
    assert!(git.work_tree.is_absolute(), "{}", git.work_tree.display());
    assert!(git.meta_dir.is_absolute(), "{}", git.meta_dir.display());
    assert!(git.meta_dir.ends_with("projects/.git/app"));
    let moved = std::env::temp_dir().join("agent/projects");
    dir.set(moved.clone());
    let git = projects.git(&project);
    assert_eq!(git.work_tree, moved.join("app"));
    assert_eq!(git.meta_dir, moved.join(".git/app"));
}

#[test]
fn a_read_takes_only_its_window() {
    use super::files::{MAX_READ_BYTES, Read, read};
    let temp = tempfile::tempdir().unwrap();
    // A two-byte character straddles the end of the first window.
    let text = format!("{}é{}", "a".repeat(MAX_READ_BYTES - 1), "b".repeat(10));
    std::fs::write(temp.path().join("big.txt"), &text).unwrap();
    let size = text.len() as u64;
    let window = |offset: u64| match read(temp.path(), "big.txt", offset).unwrap() {
        Read::File {
            text,
            size: s,
            more,
        } => {
            assert_eq!(s, size);
            (text, more)
        }
        Read::Folder { .. } => panic!("a file reads as a file"),
    };
    let (first, more) = window(0);
    assert_eq!(first.len(), MAX_READ_BYTES - 1);
    assert!(more);
    let (rest, more) = window(first.len() as u64);
    assert_eq!(rest, format!("é{}", "b".repeat(10)));
    assert!(!more);
    let (past, more) = window(size + 100);
    assert_eq!(past, "");
    assert!(!more);
}

/// ADR `a-refused-call-holds-nothing`: a bad call of a project tool changed
/// nothing, so it holds no later call.
#[tokio::test]
async fn a_bad_call_of_a_project_tool_is_a_refusal() {
    let rig = rig(false);
    for (tool, input) in [
        ("project_sync", json!({})),
        ("project_sync", json!({"project": "gone"})),
        ("project_sync", json!({"project": "app", "topic": "../x"})),
        ("project_edit", json!({"project": "app", "edits": []})),
        (
            "propose_branch",
            json!({"project": "app", "topic": "a", "message": "m"}),
        ),
        ("open_pr", json!({"project": "app", "topic": "a"})),
        ("project_drop", json!({"project": "gone"})),
        ("issues", json!({"action": "open", "project": "app"})),
        ("answer_reviews", json!({"project": "app", "topic": "a"})),
    ] {
        rig.refused(tool, input).await;
    }
    rig.ok("project_sync", json!({"project": "app"})).await;
    for edits in [
        json!([]),
        json!([{"path": "src/lib.rs", "old": "nope", "new": "x"}]),
        json!([{"path": "src/lib.rs/inner.rs", "create": "x"}]),
        json!([{"path": ".github/x", "create": "x"}]),
    ] {
        rig.refused("project_edit", json!({"project": "app", "edits": edits}))
            .await;
    }
}

#[test]
fn an_edit_batch_writes_all_or_none() {
    use crate::patches::edit::Change;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("keep.txt"), "old\n").unwrap();
    let change = |path: &str, after: Option<&str>| Change {
        path: path.to_owned(),
        before: None,
        after: after.map(str::to_owned),
    };
    // `a` and `a/b` cannot both be files: refused before any write.
    let why = super::files::write(
        root,
        &[
            change("keep.txt", Some("new\n")),
            change("a", Some("x")),
            change("a/b", Some("y")),
        ],
    )
    .unwrap_err()
    .to_string();
    assert!(why.contains("folder of"), "{why}");
    assert_eq!(
        std::fs::read_to_string(root.join("keep.txt")).unwrap(),
        "old\n"
    );
    assert!(!root.join("a").exists());
    // A write that fails late puts back the writes before it.
    std::fs::write(root.join("blocker"), "file\n").unwrap();
    let why = super::files::write(
        root,
        &[
            change("keep.txt", Some("new\n")),
            change("fresh/one.txt", Some("1")),
            change("blocker/inner.txt", Some("2")),
        ],
    )
    .unwrap_err()
    .to_string();
    assert!(why.contains("blocker/inner.txt"), "{why}");
    assert_eq!(
        std::fs::read_to_string(root.join("keep.txt")).unwrap(),
        "old\n"
    );
    assert!(!root.join("fresh").exists());
}

#[test]
fn the_shell_mode_hides_the_typed_file_tools() {
    let config = |tools| ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: String::from("https://zerg.example.com/git"),
        agent: None,
        git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
        tools,
        projects: Vec::new(),
    };
    let names = |tools| {
        let projects = Projects::new(
            config(tools),
            super::Dir::new(PathBuf::from("projects")),
            String::from(TOKEN),
            Arc::new(Remote::default()) as Arc<dyn ProviderApi>,
            Vec::new(),
        )
        .unwrap();
        super::tools(&Arc::new(projects))
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect::<Vec<_>>()
    };
    let typed = names(littleguy_core::ProjectTools::Typed);
    assert!(typed.iter().any(|name| name == "project_read"));
    assert!(typed.iter().any(|name| name == "project_edit"));
    let shell = names(littleguy_core::ProjectTools::Shell);
    assert!(!shell.iter().any(|name| name == "project_read"));
    assert!(!shell.iter().any(|name| name == "project_edit"));
    assert_eq!(
        shell.len(),
        typed.len() - 2,
        "git, branch and PR tools stay"
    );
}

#[tokio::test]
async fn an_agent_reads_the_red_ci_of_its_branch() {
    let rig = rig(false);
    // A branch that was never pushed has no CI.
    assert!(
        rig.refused(
            "project_checks",
            json!({"project": "app", "topic": "fix-b"})
        )
        .await
        .contains("project_sync")
    );
    rig.ok("project_sync", json!({"project": "app"})).await;
    assert!(
        rig.refused(
            "project_checks",
            json!({"project": "app", "topic": "fix-b"})
        )
        .await
        .contains("was not pushed")
    );
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "fix-b", "message": "Add c"}),
        )
        .await;
    let sha = pushed["commit"].as_str().unwrap().to_owned();
    rig.api.answer(
        &format!("/repos/acme/app/commits/{sha}/check-runs"),
        200,
        serde_json::to_vec(&json!({"check_runs": [
            {"id": 1, "name": "lint", "status": "completed", "conclusion": "success",
             "app": {"slug": "github-actions"}},
            {"id": 5, "name": "test", "status": "completed", "conclusion": "failure",
             "app": {"slug": "github-actions"},
             "output": {"title": "1 test failed", "summary": format!("key {SECRET}")}},
        ]}))
        .unwrap(),
    );
    rig.api.answer(
        "/repos/acme/app/check-runs/5/annotations",
        200,
        serde_json::to_vec(&json!([
            {"annotation_level": "notice", "path": "x", "start_line": 1, "message": "fine"},
            {"annotation_level": "failure", "path": "src/new.rs", "start_line": 3,
             "message": "assertion failed"},
        ]))
        .unwrap(),
    );
    let log = format!("{}thread 'c' panicked\n", "noise\n".repeat(5_000));
    rig.api
        .answer("/repos/acme/app/actions/jobs/5/logs", 200, log.into_bytes());
    let read = rig
        .ok(
            "project_checks",
            json!({"project": "app", "topic": "fix-b"}),
        )
        .await;
    assert_eq!(read["branch"], "lg/mark/fix-b");
    assert_eq!(read["sha"], sha);
    assert_eq!(read["state"], "red");
    let checks = read["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0]["conclusion"], "success");
    assert!(checks[0].get("log_tail").is_none());
    let failed = &checks[1];
    assert_eq!(failed["title"], "1 test failed");
    // A house key never comes back to the model.
    assert_eq!(failed["summary"], "key <secret>");
    assert_eq!(
        failed["annotations"],
        json!(["src/new.rs:3: assertion failed"])
    );
    let tail = failed["log_tail"].as_str().unwrap();
    assert!(tail.starts_with("[the first"), "{tail}");
    assert!(tail.ends_with("thread 'c' panicked\n"));
    assert!(tail.chars().count() < 12_100);
    // Each call is a read.
    let calls = rig.api.calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .all(|c| c.method == "GET" && c.integration == "github")
    );
    assert_eq!(calls.len(), 3);
    // With no proxy, GitHub answers with a link, which lg reads itself. It
    // opens an https link only.
    let logs = "/repos/acme/app/actions/jobs/5/logs";
    rig.api.answer(logs, 302, "http://127.0.0.1:1/log");
    let topic = json!({"project": "app", "topic": "fix-b"});
    let read = rig.ok("project_checks", topic).await;
    let why = read["checks"][1]["log_tail"].as_str().unwrap();
    assert!(why.contains("not an https address"), "{why}");
}

#[tokio::test]
async fn a_branch_whose_checks_pass_is_green_and_a_refused_read_says_why() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "ok", "message": "Add c"}),
        )
        .await;
    let sha = pushed["commit"].as_str().unwrap().to_owned();
    let path = format!("/repos/acme/app/commits/{sha}/check-runs");
    rig.api.answer(
        &path,
        200,
        serde_json::to_vec(&json!({"check_runs": [
            {"id": 1, "name": "lint", "status": "completed", "conclusion": "success"},
        ]}))
        .unwrap(),
    );
    let read = rig
        .ok("project_checks", json!({"project": "app", "topic": "ok"}))
        .await;
    assert_eq!(read["state"], "green");
    rig.api.answer(
        &path,
        200,
        serde_json::to_vec(&json!({"check_runs": [
            {"id": 1, "name": "lint", "status": "in_progress", "conclusion": null},
        ]}))
        .unwrap(),
    );
    let read = rig
        .ok("project_checks", json!({"project": "app", "topic": "ok"}))
        .await;
    assert_eq!(read["state"], "running");
    rig.api.answer(
        &path,
        200,
        serde_json::to_vec(&json!({"check_runs": [
            {"id": 1, "name": "lint", "status": "completed", "conclusion": "success"},
            {"id": 2, "name": "slow", "status": "completed", "conclusion": "stale"},
        ]}))
        .unwrap(),
    );
    let read = rig
        .ok("project_checks", json!({"project": "app", "topic": "ok"}))
        .await;
    // A stale check never passed.
    assert_eq!(read["state"], "running");
    rig.api
        .answer(&path, 403, br#"{"message": "refused by zerg"}"#.to_vec());
    let why = rig
        .refused("project_checks", json!({"project": "app", "topic": "ok"}))
        .await;
    assert!(
        why.contains("status 403") && why.contains("refused by zerg"),
        "{why}"
    );
    assert!(
        rig.refused("project_checks", json!({"project": "app", "topic": "../x"}))
            .await
            .contains("not a topic")
    );
}

#[tokio::test]
async fn the_checks_of_a_big_matrix_are_read_page_by_page() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/new.rs", "create": "pub fn c() {}\n"}]}),
    )
    .await;
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "big", "message": "Add c"}),
        )
        .await;
    let sha = pushed["commit"].as_str().unwrap().to_owned();
    let path = format!("/repos/acme/app/commits/{sha}/check-runs");
    let passing: Vec<Value> = (0..100)
        .map(|n| json!({"id": n, "name": format!("pass-{n}"), "conclusion": "success"}))
        .collect();
    rig.api.answer(
        &path,
        200,
        serde_json::to_vec(&json!({"total_count": 101, "check_runs": passing})).unwrap(),
    );
    // The one failure is on the second page.
    rig.api.answer(
        &format!("{path}?page=2"),
        200,
        serde_json::to_vec(&json!({"total_count": 101, "check_runs": [
            {"id": 500, "name": "late", "conclusion": "failure"}
        ]}))
        .unwrap(),
    );
    let read = rig
        .ok("project_checks", json!({"project": "app", "topic": "big"}))
        .await;
    assert_eq!(read["state"], "red");
    assert_eq!(read["checks"].as_array().unwrap().len(), 101);
    // A head with more runs than ten pages is never green.
    rig.api.answer(
        &path,
        200,
        serde_json::to_vec(&json!({"total_count": 5000, "check_runs": [
            {"id": 1, "name": "lint", "conclusion": "success"}
        ]}))
        .unwrap(),
    );
    rig.api.answer(
        &format!("{path}?page=2"),
        200,
        serde_json::to_vec(&json!({"total_count": 5000, "check_runs": [
            {"id": 2, "name": "lint-2", "conclusion": "success"}
        ]}))
        .unwrap(),
    );
    let read = rig
        .ok("project_checks", json!({"project": "app", "topic": "big"}))
        .await;
    assert_eq!(read["state"], "incomplete");
}

#[tokio::test]
async fn a_topic_that_clashes_with_a_pushed_branch_is_refused_by_name() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let create = |path: &str| json!({"project": "app", "edits": [{"path": path, "create": "x\n"}]});
    let push = |topic: &str| json!({"project": "app", "topic": topic, "message": topic});
    rig.ok("project_edit", create("one.txt")).await;
    let first = rig.ok("propose_branch", push("a")).await;
    rig.ok("project_edit", create("two.txt")).await;
    let deeper = rig.refused("propose_branch", push("a/b")).await;
    assert!(deeper.contains("`a/b`"), "{deeper}");
    assert!(deeper.contains("`lg/mark/a`"), "{deeper}");
    assert!(!deeper.contains("cannot lock ref"), "{deeper}");
    assert!(rig.remote_branch("lg/mark/a/b").is_none());
    // The refusal comes before the commit, so the change stays in the
    // checkout for a push with another topic.
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["head"], first["commit"]);
    rig.ok("propose_branch", push("c/d")).await;
    rig.ok("project_edit", create("three.txt")).await;
    let shallower = rig.refused("propose_branch", push("c")).await;
    assert!(shallower.contains("`c`"), "{shallower}");
    assert!(shallower.contains("`lg/mark/c/d`"), "{shallower}");
    assert!(rig.remote_branch("lg/mark/c").is_none());
    // A clash more than one level away is found in both orders.
    let far = rig.refused("propose_branch", push("a/x/y")).await;
    assert!(far.contains("`lg/mark/a`"), "{far}");
    rig.ok("propose_branch", push("e/f/g")).await;
    rig.ok("project_edit", create("four.txt")).await;
    let near = rig.refused("propose_branch", push("e")).await;
    assert!(near.contains("`lg/mark/e/f/g`"), "{near}");
    // The same topic again only adds a commit.
    rig.ok("propose_branch", push("c/d")).await;
}

#[tokio::test]
async fn a_push_after_a_branch_was_deleted_drops_its_stale_tracking_ref() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    let create = |path: &str| json!({"project": "app", "edits": [{"path": path, "create": "x\n"}]});
    rig.ok("project_edit", create("one.txt")).await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "a", "message": "one"}),
    )
    .await;
    // GitHub deletes the branch of a merged PR. The local tracking ref of
    // `a` stays until the next push.
    sh_git(&rig.remote, &["update-ref", "-d", "refs/heads/lg/mark/a"]);
    rig.ok("project_edit", create("two.txt")).await;
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "a/b", "message": "two"}),
        )
        .await;
    assert_eq!(pushed["branch"], "lg/mark/a/b");
    assert!(rig.remote_branch("lg/mark/a/b").is_some());
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["branches"], json!(["lg/mark/a/b"]));
    rig.ok(
        "open_pr",
        json!({"project": "app", "topic": "a/b", "title": "t", "body": "b"}),
    )
    .await;
    // The reverse: a stale `a/b` does not stop a push of `a`.
    sh_git(&rig.remote, &["update-ref", "-d", "refs/heads/lg/mark/a/b"]);
    rig.ok("project_edit", create("three.txt")).await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "a", "message": "three"}),
    )
    .await;
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["branches"], json!(["lg/mark/a"]));
    // The tracking ref of the base stays.
    assert_eq!(status["commits_past_base"], 3);
}

#[tokio::test]
async fn a_clash_check_that_cannot_reach_the_remote_leaves_the_checkout() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
    let moved = rig.remote.with_extension("moved");
    std::fs::rename(&rig.remote, &moved).unwrap();
    let refusal = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "x"}),
        )
        .await;
    assert!(refusal.contains("ls-remote"), "{refusal}");
    std::fs::rename(&moved, &rig.remote).unwrap();
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["commits_past_base"], 0);
    assert_eq!(status["changed"], json!(["?? note.txt"]));
}

#[tokio::test]
async fn a_branch_of_a_person_that_clashes_is_named_for_the_owner() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    sh_git(&rig.remote, &["branch", "lg/mark", "main"]);
    std::fs::write(rig.checkout().join("note.txt"), "hi\n").unwrap();
    let refusal = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "x"}),
        )
        .await;
    assert!(refusal.contains("`lg/mark`"), "{refusal}");
    assert!(refusal.contains("ask the owner"), "{refusal}");
    assert!(rig.remote_branch("lg/mark/x").is_none());
}

#[test]
fn a_read_path_may_name_github_in_upper_or_lower_case() {
    use super::files::readable;
    assert!(readable(".GitHub/workflows/ci.yml"));
    assert!(readable(".GITHUB"));
    assert!(readable(""));
    for path in [".GitHub/../x", ".GitHub/.git/config", ".GIT/config", "a//b"] {
        assert!(!readable(path), "{path}");
    }
}

#[tokio::test]
async fn a_read_may_open_github_in_upper_or_lower_case() {
    let rig = rig(false);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::create_dir_all(rig.checkout().join(".GitHub")).unwrap();
    std::fs::write(rig.checkout().join(".GitHub/notes.md"), "hi\n").unwrap();
    let read = rig
        .ok(
            "project_read",
            json!({"project": "app", "path": ".GitHub/notes.md"}),
        )
        .await;
    assert_eq!(read["text"], "hi\n");
    // An edit still never writes there.
    let edit = rig
        .refused(
            "project_edit",
            json!({"project": "app", "edits": [{"path": ".GitHub/notes.md", "old": "hi", "new": "ho"}]}),
        )
        .await;
    assert!(edit.contains(".github/"), "{edit}");
}

/// ADR `projects-with-your-own-account`: with no proxy, the remote is the
/// repository on the git host, and the account of the owner signs in.
#[tokio::test]
async fn a_project_works_with_the_account_of_the_owner() {
    use super::login::{Logins, tests::One};
    let on = |account: &'static str| {
        rig_with(
            false,
            &[],
            |mut config| {
                config.git_url.push_str("/github");
                config.git_token_env = None;
                config.projects[0].integration = account.to_owned();
                config
            },
            |mut projects| {
                projects.logins = Logins::Accounts(Arc::new(One("gho_secret")));
                projects.agent = projects.logins.agent(&projects.config).unwrap();
                projects
            },
        )
    };
    let rig = on("github");
    rig.ok("project_sync", json!({"project": "app"})).await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [
            {"path": "src/lib.rs", "old": "fn a() {}", "new": "fn a() { b() }"}
        ]}),
    )
    .await;
    let topic = json!({"project": "app", "topic": "call-b", "message": "Call b from a"});
    let pushed = rig.ok("propose_branch", topic).await;
    assert_eq!(pushed["branch"], "lg/littleguy/call-b");
    let heads = sh_git(&rig.remote, &["branch", "--list", "lg/*"]);
    assert_eq!(heads.trim(), "lg/littleguy/call-b");
    // An account that is not connected says how to connect it.
    let gone = on("gone");
    let refusal = gone
        .refused("project_sync", json!({"project": "app"}))
        .await;
    assert!(refusal.contains("lg connect gone"), "{refusal}");
}
