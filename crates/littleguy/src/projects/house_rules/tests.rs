//! The rules of a repository in the results of the project tools, on a
//! bare repository on disk.

use autumn_harvest_agent::{ChatMessage, ChatRole, ErrorKind, FnTool, RunId};

use super::super::tests::{Rig, SECRET, rig_with, sh_git};
use super::*;

const TOP: &str = "Never push to main.";
const FOLDER: &str = "Test the API with a real server.";
/// What a call without rules brings.
const NOTHING: [(String, String); 0] = [];

struct Rules {
    rig: Rig,
    told: Arc<HouseRules>,
    mark: Arc<Untrusted>,
}

/// The tools of `app`, with `files` on `main`.
fn rules_with(files: &[(&str, &str)]) -> Rules {
    let mark = Arc::new(Untrusted::default());
    let told = Arc::new(HouseRules::new(Arc::clone(&mark)));
    let rig = rig_with(
        true,
        files,
        |config| config,
        |projects| projects.with_house_rules(Arc::clone(&told)),
    );
    Rules { rig, told, mark }
}

impl Rules {
    /// The files that a call brings, with their texts.
    async fn brings(&self, name: &str, mut input: Value) -> Vec<(String, String)> {
        input["project"] = json!("app");
        files_of(&self.rig.ok(name, input).await)
    }

    /// Shows the model a request with `results`.
    fn show(&self, results: &[&Value]) {
        let content = results
            .iter()
            .map(|result| ContentPart::ToolResult {
                tool_call_id: String::from("c"),
                content: format!("{result}\n[a note of the engine]"),
            })
            .collect();
        self.told.sees(&ChatRequest {
            messages: vec![ChatMessage {
                role: ChatRole::Tool,
                content,
            }],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        });
    }

    /// Commits a change on `main` of the remote.
    fn upstream(&self, change: impl FnOnce(&std::path::Path)) {
        let clone = tempfile::tempdir().unwrap();
        let remote = self.rig.remote.to_str().unwrap();
        sh_git(clone.path(), &["clone", "-q", "-b", "main", remote, "."]);
        change(clone.path());
        sh_git(clone.path(), &["add", "-A"]);
        sh_git(clone.path(), &["commit", "-q", "-m", "change"]);
        sh_git(clone.path(), &["push", "-q", "origin", "HEAD:main"]);
    }
}

fn files_of(result: &Value) -> Vec<(String, String)> {
    result[HOUSE_RULES_KEY]["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|file| {
            let text = |key: &str| file[key].as_str().unwrap().to_owned();
            (text("file"), text("text"))
        })
        .collect()
}

fn file(name: &str, text: &str) -> (String, String) {
    (name.to_owned(), text.to_owned())
}

#[tokio::test]
async fn a_first_call_brings_the_top_rules_and_a_first_call_in_a_folder_brings_its_own() {
    let it = rules_with(&[
        ("AGENTS.md", TOP),
        ("CLAUDE.md", "@AGENTS.md"),
        ("api/AGENTS.md", FOLDER),
        ("api/src/x.rs", "fn x() {}\n"),
        ("web/CLAUDE.md", "Use maud."),
        ("web/page.rs", "fn p() {}\n"),
    ]);
    assert!(!it.mark.seen());
    // Work starts with a sync, and the top rules come with it.
    assert_eq!(
        it.brings("project_sync", json!({})).await,
        [file("AGENTS.md", TOP)]
    );
    assert!(it.mark.seen(), "the rules are outside text");
    // A later op reads the mark from the transcript.
    let result = json!({HOUSE_RULES_KEY: {"files": []}}).to_string();
    it.mark.reset(&[ChatMessage {
        role: ChatRole::Tool,
        content: vec![ContentPart::ToolResult {
            tool_call_id: String::from("c"),
            content: result,
        }],
    }]);
    assert!(it.mark.seen());
    // Each file comes once.
    assert_eq!(
        it.brings("project_read", json!({"path": "src/lib.rs"}))
            .await,
        NOTHING
    );
    assert_eq!(
        it.brings("project_read", json!({"path": "api/src/x.rs"}))
            .await,
        [file("api/AGENTS.md", FOLDER)]
    );
    // A folder with no AGENTS.md has a CLAUDE.md in its place.
    let edits = json!([{"path": "web/page.rs", "old": "p()", "new": "q()"}]);
    assert_eq!(
        it.brings("project_edit", json!({"edits": edits})).await,
        [file("web/CLAUDE.md", "Use maud.")]
    );
}

#[tokio::test]
async fn a_repository_with_no_rules_adds_nothing() {
    let it = rules_with(&[]);
    let synced = it.rig.ok("project_sync", json!({"project": "app"})).await;
    assert!(synced.get(HOUSE_RULES_KEY).is_none(), "{synced}");
    assert!(!it.mark.seen());
}

/// The mask, the window and a context reset take old results out of a
/// request.
#[tokio::test]
async fn rules_that_left_the_request_come_again() {
    let it = rules_with(&[("AGENTS.md", TOP)]);
    let synced = it.rig.ok("project_sync", json!({"project": "app"})).await;
    let read = json!({"path": "src/lib.rs"});
    it.show(&[&synced]);
    assert_eq!(it.brings("project_read", read.clone()).await, NOTHING);
    it.show(&[&json!("[littleguy hid this result]")]);
    assert_eq!(
        it.brings("project_read", read).await,
        [file("AGENTS.md", TOP)]
    );
}

/// The owner merges what is on the base branch. A text that the agent wrote
/// must not become a rule for its later runs.
#[tokio::test]
async fn only_merged_rules_count_and_a_merged_change_comes_again() {
    let it = rules_with(&[("AGENTS.md", TOP)]);
    it.brings("project_sync", json!({})).await;
    let edits = json!([{"path": "AGENTS.md", "old": "Never", "new": "Always"}]);
    it.brings("project_edit", json!({"edits": edits})).await;
    let push = json!({"topic": "rules", "message": "Change the rules"});
    it.brings("propose_branch", push).await;
    it.show(&[]);
    assert_eq!(
        it.brings("project_sync", json!({"topic": "rules"})).await,
        [file("AGENTS.md", TOP)]
    );
    it.upstream(|dir| std::fs::write(dir.join("AGENTS.md"), "Squash each PR.").unwrap());
    assert_eq!(
        it.brings("project_sync", json!({})).await,
        [file("AGENTS.md", "Squash each PR.")]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_reads_its_target_and_never_leaves_the_repository() {
    use std::os::unix::fs::symlink;
    let it = rules_with(&[("CLAUDE.md", TOP), ("a/x", ""), ("b/x", "")]);
    it.upstream(|dir| {
        symlink("CLAUDE.md", dir.join("AGENTS.md")).unwrap();
        symlink("/etc/passwd", dir.join("a/AGENTS.md")).unwrap();
        // An empty file says nothing, so the next one counts.
        std::fs::write(dir.join("b/AGENTS.md"), " \n").unwrap();
        std::fs::write(dir.join("b/CLAUDE.md"), FOLDER).unwrap();
    });
    assert_eq!(
        it.brings("project_sync", json!({})).await,
        [file("AGENTS.md", TOP)]
    );
    assert_eq!(
        it.brings("project_read", json!({"path": "a/x"})).await,
        NOTHING
    );
    assert_eq!(
        it.brings("project_read", json!({"path": "b/x"})).await,
        [file("b/CLAUDE.md", FOLDER)]
    );
}

#[tokio::test]
async fn long_rules_say_where_they_stop_and_the_next_file_waits_its_turn() {
    let long = format!("The key is {SECRET}. {}", "é".repeat(MOST_BYTES));
    let it = rules_with(&[("AGENTS.md", &long), ("src/AGENTS.md", FOLDER)]);
    it.brings("project_sync", json!({})).await;
    it.show(&[]);
    let read = json!({"project": "app", "path": "src/lib.rs"});
    let first = it.rig.ok("project_read", read.clone()).await;
    let shown = files_of(&first);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].1.len() <= MOST_BYTES && shown[0].1.len() > MOST_BYTES - 2);
    assert!(shown[0].1.starts_with("The key is <secret>. é"));
    let rules = &first[HOUSE_RULES_KEY];
    assert!(rules["files"][0]["cut"].is_string());
    assert_eq!(rules["not_shown_yet"], json!(["src/AGENTS.md"]));
    let second = it.rig.ok("project_read", read).await;
    assert_eq!(files_of(&second), [file("src/AGENTS.md", FOLDER)]);
}

#[tokio::test]
async fn a_script_brings_the_rules_of_its_folders_and_a_failed_call_brings_none() {
    let it = rules_with(&[("AGENTS.md", TOP), ("api/AGENTS.md", FOLDER)]);
    let code = FnTool::new("run_code", "Runs.", json!({}), |input: Value| async move {
        if input["code"] == "false" {
            return Err(AgentError::new(ErrorKind::Tool, "broken"));
        }
        Ok(json!({"exit_code": 0}))
    })
    .shared();
    let code = ruled(code, &it.rig.projects);
    let run = async |input: Value| {
        let ctx = ToolContext::new(RunId::new("r"), String::from("c"));
        code.execute(input, &ctx).await.map(|ran| files_of(&ran))
    };
    let api = json!({"project": "app", "code": "cd api && cargo test"});
    // No sync yet, so there is no base branch to read.
    assert_eq!(run(api.clone()).await.unwrap(), []);
    it.brings("project_sync", json!({})).await;
    it.show(&[]);
    assert!(
        run(json!({"project": "app", "code": "false"}))
            .await
            .is_err()
    );
    assert_eq!(run(json!({"code": "cat api/x"})).await.unwrap(), []);
    assert_eq!(
        run(api.clone()).await.unwrap(),
        [file("AGENTS.md", TOP), file("api/AGENTS.md", FOLDER)]
    );
    assert_eq!(run(api).await.unwrap(), []);
}

#[test]
fn only_a_blob_has_a_text() {
    assert_eq!(
        blob_of(b"abc blob 2\nhi\n"),
        Some((String::from("abc"), String::from("hi")))
    );
    for other in [
        &b"HEAD:x missing\n"[..],
        b"symlink 11\n/etc/passwd\n",
        b"abc tree 2\nhi\n",
        b"abc blob 9\nhi\n",
        b"",
    ] {
        assert_eq!(blob_of(other), None);
    }
}
