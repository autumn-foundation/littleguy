//! Two conversations of one assistant in one project, on real git.

use autumn_harvest_agent::{Tool, ToolContext};
use serde_json::{Value, json};

use super::super::tests::{Rig, rig, sh_git};
use super::*;

/// The project tools of one conversation.
struct Chat {
    tools: Vec<Arc<dyn Tool>>,
    dir: PathBuf,
}

impl Chat {
    fn at(rig: &Rig, holds: &Arc<Holds>, seat: u64) -> Self {
        let projects = Projects::clone(&rig.projects).with_seat(seat, Arc::clone(holds));
        let dir = place(&rig.dir, "app", seat).0;
        Self {
            tools: super::super::tools(&Arc::new(projects)),
            dir,
        }
    }

    async fn call(&self, name: &str, mut input: Value) -> Result<Value, AgentError> {
        input["project"] = json!("app");
        let ctx = ToolContext::new(autumn_harvest_agent::RunId::new("r"), "c");
        let tool = self.tools.iter().find(|tool| tool.name() == name).unwrap();
        tool.execute(input, &ctx).await
    }

    async fn ok(&self, name: &str, input: Value) -> Value {
        self.call(name, input)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// The text of a refusal. The call changed nothing, so its kind says so
    /// (ADR `a-refused-call-holds-nothing`).
    async fn refused(&self, name: &str, input: Value) -> String {
        let error = self.call(name, input).await.unwrap_err();
        assert_eq!(
            error.kind(),
            autumn_harvest_agent::ErrorKind::Refused,
            "{name}: {error}"
        );
        error.to_string()
    }

    /// Writes a new file.
    async fn write(&self, path: &str) {
        let edits = json!({"edits": [{"path": path, "create": "text\n"}]});
        self.ok("project_edit", edits).await;
    }

    async fn push(&self, topic: &str) -> Result<Value, AgentError> {
        let input = json!({"topic": topic, "message": format!("Work on {topic}")});
        self.call("propose_branch", input).await
    }
}

fn chats() -> (Rig, Arc<Holds>, Chat, Chat) {
    let rig = rig(false);
    let holds = Arc::new(Holds::default());
    let main = Chat::at(&rig, &holds, MAIN_SEAT);
    let third = Chat::at(&rig, &holds, 3);
    (rig, holds, main, third)
}

#[tokio::test]
async fn each_conversation_writes_a_checkout_of_its_own() {
    let (rig, _holds, main, third) = chats();
    tokio::join!(
        main.ok("project_sync", json!({})),
        third.ok("project_sync", json!({}))
    );
    main.write("main.txt").await;
    third.write("third.txt").await;
    assert!(main.dir.join("main.txt").is_file());
    assert!(!main.dir.join("third.txt").exists());
    assert!(third.dir.join("third.txt").is_file());
    assert!(!third.dir.join("main.txt").exists());
    let status = third.ok("project_status", json!({})).await;
    assert_eq!(status["changed"], json!(["?? third.txt"]));
    let status = main.ok("project_status", json!({})).await;
    assert_eq!(status["changed"], json!(["?? main.txt"]));
    assert_eq!(status["side_threads_with_a_checkout"], json!(["#3"]));
    // Both push at once, each to a branch of its own.
    let (one, two) = tokio::join!(main.push("one"), third.push("two"));
    assert_eq!(one.unwrap()["files"], json!(["main.txt"]));
    assert_eq!(two.unwrap()["files"], json!(["third.txt"]));
    assert_eq!(rig.remote_file("lg/mark/two", "third.txt"), "text\n");
}

#[tokio::test]
async fn a_thread_can_be_the_first_in_a_project() {
    let (_rig, _holds, main, third) = chats();
    let error = third.refused("project_read", json!({})).await;
    assert!(error.contains("project_sync"), "{error}");
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    // The main chat still has no checkout.
    let status = main.ok("project_status", json!({})).await;
    assert_eq!(status["checked_out"], false);
    main.ok("project_sync", json!({})).await;
    main.write("main.txt").await;
}

#[tokio::test]
async fn a_topic_of_another_conversation_keeps_its_commits() {
    let (rig, _holds, main, third) = chats();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    main.write("main.txt").await;
    main.push("fix").await.unwrap();
    third.write("third.txt").await;
    let error = third.push("fix").await.unwrap_err().to_string();
    assert!(error.contains("your main chat"), "{error}");
    // It goes on from the branch, and the push then loses nothing.
    third
        .ok("project_sync", json!({"topic": "fix", "discard": true}))
        .await;
    third.write("third.txt").await;
    third.push("fix").await.unwrap();
    assert_eq!(rig.remote_file("lg/mark/fix", "main.txt"), "text\n");
    // The topic is the thread's now.
    main.write("more.txt").await;
    let error = main.push("fix").await.unwrap_err().to_string();
    assert!(error.contains("side thread #3"), "{error}");
    // Its own topic takes a second push.
    third.write("fourth.txt").await;
    third.push("fix").await.unwrap();
}

#[tokio::test]
async fn a_drop_never_loses_the_work_of_a_thread() {
    let (_rig, _holds, main, third) = chats();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    let error = main.refused("project_drop", json!({})).await;
    assert!(error.contains("#3"), "{error}");
    assert!(main.dir.is_dir() && third.dir.is_dir());
    third.push("two").await.unwrap();
    main.ok("project_drop", json!({})).await;
    assert!(!main.dir.exists() && !third.dir.exists());
    // A thread drops its own checkout only.
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    third.ok("project_drop", json!({})).await;
    assert!(main.dir.is_dir() && !third.dir.exists());
    main.write("main.txt").await;
}

/// A write that is on its way when the main chat drops the project counts
/// as work of the thread.
#[tokio::test]
async fn a_drop_waits_for_a_write_in_the_checkout_of_a_thread() {
    let (_rig, holds, main, third) = chats();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    let writing = holds.checkout("app", 3).await;
    let wait = std::time::Duration::from_millis(300);
    let edits = json!({"edits": [{"path": "late.txt", "create": "text\n"}]});
    let edit = tokio::time::timeout(wait, third.call("project_edit", edits)).await;
    assert!(edit.is_err(), "an edit takes its turn");
    let mut drop_call = Box::pin(main.call("project_drop", json!({})));
    let dropped = tokio::time::timeout(wait, &mut drop_call).await;
    assert!(dropped.is_err(), "the drop waits");
    std::fs::write(third.dir.join("third.txt"), "text\n").unwrap();
    drop(writing);
    let error = drop_call.await.unwrap_err().to_string();
    assert!(error.contains("#3"), "{error}");
    assert!(third.dir.join("third.txt").is_file());
    // A write after the drop reads that the checkout is gone.
    third.push("two").await.unwrap();
    main.ok("project_drop", json!({})).await;
    let edits = json!({"edits": [{"path": "late.txt", "create": "text\n"}]});
    let error = third.refused("project_edit", edits).await;
    assert!(error.contains("project_sync"), "{error}");
    assert!(!third.dir.exists());
}

/// The mutant gate reads the commits of a thread in the shared git folder,
/// also when the main chat has no checkout.
#[cfg(feature = "mutants")]
#[tokio::test]
async fn the_gate_builds_the_arms_of_a_thread_without_a_main_checkout() {
    use littleguy_stores::mutant_runs::NewMutantRun;

    use crate::projects::gate::{old_commit, tests::gated_with};

    let (rig, stores, _wake, _zerg) = gated_with(true, false, &[("a.rs", "// a\n")]).await;
    let holds = Arc::new(Holds::default());
    let third = Chat::at(&rig, &holds, 3);
    third.ok("project_sync", json!({})).await;
    let edits = json!({"edits": [
        {"path": "tests/new.rs", "create": "#[test]\nfn new() {}\n"},
    ]});
    third.ok("project_edit", edits).await;
    third.push("two").await.unwrap();
    let read = |args: &[&str]| {
        let args = [&["--git-dir", ".git/app"], args].concat();
        sh_git(&rig.dir, &args).trim_end().to_owned()
    };
    let new = NewMutantRun {
        project: String::from("app"),
        branch: String::from("lg/mark/two"),
        head: read(&["rev-parse", "refs/remotes/origin/lg/mark/two"]),
        fork: read(&["rev-parse", "refs/remotes/origin/main"]),
        files: Vec::new(),
        tests: vec![String::from("tests/new.rs")],
    };
    let id = stores.queue_mutant_run(&new, 1).unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    let project = rig.projects.config.project("app").unwrap();
    let git = rig.projects.shared_git(project);
    let old = old_commit(&git, &run).await.unwrap();
    let files = |commit: &str| read(&["ls-tree", "-r", "--name-only", commit]);
    assert!(files(&run.head).lines().any(|path| path == "tests/new.rs"));
    // The old arm holds an added test file as an empty one.
    assert_eq!(
        read(&["show", &format!("{}:tests/new.rs", run.head)])
            .lines()
            .count(),
        2
    );
    assert_eq!(read(&["show", &format!("{old}:tests/new.rs")]), "");
}

/// A branch belongs to the project, so each conversation opens its PR, also
/// one with no checkout.
#[tokio::test]
async fn a_conversation_without_a_checkout_opens_the_pr_of_another() {
    let (_rig, _holds, main, third) = chats();
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    let pr = json!({"topic": "two", "title": "Two", "body": "Work."});
    main.ok("open_pr", pr).await;
    let pr = json!({"topic": "three", "title": "Three", "body": "Work."});
    let error = main.refused("open_pr", pr).await;
    assert!(error.contains("was not pushed"), "{error}");
}

#[tokio::test]
async fn an_archive_keeps_work_that_no_branch_holds() {
    let (rig, holds, main, third) = chats();
    let id = SubthreadId::new(3).unwrap();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    tidy(
        &rig.dir,
        id,
        &holds,
        Some((&rig.projects.config, &rig.projects.logins)),
    )
    .await;
    assert!(third.dir.join("third.txt").is_file());
    third.push("two").await.unwrap();
    tidy(
        &rig.dir,
        id,
        &holds,
        Some((&rig.projects.config, &rig.projects.logins)),
    )
    .await;
    assert!(!third.dir.exists() && main.dir.is_dir());
    assert_eq!(linked(&rig.dir, "app"), [] as [u64; 0]);
    // A thread that is back starts again.
    third.ok("project_sync", json!({"topic": "two"})).await;
    assert!(third.dir.join("third.txt").is_file());
}

/// The remote no longer holds the pushed commit, but the tracking ref
/// still does. Both cleanup paths must leave the checkout in place.
#[tokio::test]
async fn an_archive_keeps_a_thread_after_remote_branch_deletion() {
    let (rig, holds, main, third) = chats();
    let id = SubthreadId::new(3).unwrap();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    sh_git(&rig.remote, &["update-ref", "-d", "refs/heads/lg/mark/two"]);
    tidy(
        &rig.dir,
        id,
        &holds,
        Some((&rig.projects.config, &rig.projects.logins)),
    )
    .await;
    assert!(third.dir.join("third.txt").is_file());
    assert_eq!(linked(&rig.dir, "app"), [3]);
}

#[tokio::test]
async fn a_parent_drop_keeps_a_thread_after_remote_branch_deletion() {
    let (rig, _holds, main, third) = chats();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    sh_git(&rig.remote, &["update-ref", "-d", "refs/heads/lg/mark/two"]);
    let error = main.refused("project_drop", json!({})).await;
    assert!(error.contains("#3"), "{error}");
    assert!(third.dir.join("third.txt").is_file());
    assert!(rig.dir.join(".git/app").is_dir());
}

#[tokio::test]
async fn an_unavailable_remote_keeps_side_thread_work() {
    let (rig, holds, main, third) = chats();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    std::fs::rename(&rig.remote, rig.remote.with_extension("offline")).unwrap();
    let id = SubthreadId::new(3).unwrap();
    tidy(
        &rig.dir,
        id,
        &holds,
        Some((&rig.projects.config, &rig.projects.logins)),
    )
    .await;
    assert!(third.dir.join("third.txt").is_file());
    let error = main.refused("project_drop", json!({})).await;
    assert!(error.contains("#3"), "{error}");
    assert!(rig.dir.join(".git/app").is_dir());
}

#[tokio::test]
async fn an_archive_without_remote_credentials_keeps_committed_work() {
    let (rig, holds, _main, third) = chats();
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    let id = SubthreadId::new(3).unwrap();
    tidy(&rig.dir, id, &holds, None).await;
    assert!(third.dir.join("third.txt").is_file());
    assert_eq!(linked(&rig.dir, "app"), [3]);
}

/// A remote branch can advance and still contain all of a thread's work.
#[tokio::test]
async fn an_archive_removes_a_thread_when_the_remote_has_its_descendant() {
    let (rig, holds, main, third) = chats();
    third.ok("project_sync", json!({})).await;
    third.write("third.txt").await;
    third.push("two").await.unwrap();
    main.ok("project_sync", json!({"topic": "two"})).await;
    main.write("next.txt").await;
    main.push("two").await.unwrap();
    let id = SubthreadId::new(3).unwrap();
    tidy(
        &rig.dir,
        id,
        &holds,
        Some((&rig.projects.config, &rig.projects.logins)),
    )
    .await;
    assert!(!third.dir.exists());
    assert_eq!(rig.remote_file("lg/mark/two", "third.txt"), "text\n");
    assert_eq!(rig.remote_file("lg/mark/two", "next.txt"), "text\n");
}

#[tokio::test]
async fn git_cleans_up_no_checkout_of_a_thread() {
    let (rig, _holds, main, third) = chats();
    main.ok("project_sync", json!({})).await;
    third.ok("project_sync", json!({})).await;
    let git = rig.dir.join(".git/app");
    let pruned = std::process::Command::new("git")
        .args(["worktree", "prune", "--expire", "now"])
        .env("GIT_DIR", &git)
        .status()
        .unwrap();
    assert!(pruned.success());
    third.write("third.txt").await;
    assert_eq!(linked(&rig.dir, "app"), [3]);
}

#[cfg(feature = "project-sprite")]
#[tokio::test]
async fn one_conversation_at_a_time_writes_a_project_sprite() {
    let rig = rig(false);
    let holds = Arc::new(Holds::default());
    let at = |seat| {
        let mut projects = Projects::clone(&rig.projects).with_seat(seat, Arc::clone(&holds));
        projects.config.projects[0].sprite = true;
        projects
    };
    let (main, third) = (at(MAIN_SEAT), at(3));
    let project = main.config.projects[0].clone();
    assert!(third.on_sprite(&project, Some("r")).unwrap());
    let error = main.on_sprite(&project, Some("r")).unwrap_err().to_string();
    assert!(error.contains("side thread #3"), "{error}");
    // A read needs no turn.
    assert!(main.on_sprite(&project, None).unwrap());
    holds.release(3);
    assert!(main.on_sprite(&project, Some("r")).unwrap());
}
