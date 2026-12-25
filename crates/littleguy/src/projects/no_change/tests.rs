//! `no_change_needed` on the rig of the project tools: a bare repository
//! that stands in for the git proxy.

use std::sync::Arc;

use littleguy_stores::SqliteStores;
use serde_json::{Value, json};

#[cfg(feature = "self-debug")]
use super::concluded;
use super::{DESCRIPTION, lines_of};
use crate::projects::tests::{Rig, rig_with, sh_git};

fn verdict_rig() -> (Rig, Arc<SqliteStores>) {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let kept = Arc::clone(&stores);
    let rig = rig_with(
        false,
        &[("docs/guide.md", "one\ntwo\nthree")],
        |config| config,
        move |projects| projects.with_verdicts(kept),
    );
    (rig, stores)
}

async fn synced() -> (Rig, Arc<SqliteStores>) {
    let (rig, stores) = verdict_rig();
    rig.ok("project_sync", json!({"project": "app"})).await;
    (rig, stores)
}

/// Runs git on the checkout of the project, as the daemon lays it out.
#[cfg(unix)]
fn checkout_git(rig: &Rig, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(rig.checkout())
        .env("GIT_DIR", rig.dir.join(".git/app"))
        .env("GIT_WORK_TREE", rig.checkout())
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

fn main_head(rig: &Rig) -> String {
    sh_git(&rig.remote, &["rev-parse", "main"])
        .trim()
        .to_owned()
}

fn call(evidence: &Value, remaining: &Value) -> Value {
    json!({
        "project": "app",
        "subject": {"issue": 12},
        "reason": "already_fixed",
        "evidence": evidence,
        "remaining": remaining,
        "summary": "b() already returns early on empty input.",
    })
}

fn kept(stores: &SqliteStores) -> usize {
    stores.verdicts(None, 100).unwrap().len()
}

#[tokio::test]
async fn a_verdict_with_checked_evidence_concludes_and_is_kept() {
    let (rig, stores) = synced().await;
    let head = main_head(&rig);
    let answer = rig
        .ok(
            "no_change_needed",
            call(
                &json!([{"commit": &head[..10]}, {"path": "src/lib.rs", "line": 2}, {"issue": 9}]),
                &json!([]),
            ),
        )
        .await;
    assert_eq!(answer["concluded"], true);
    assert_eq!(answer["subject"], "issue 12");
    assert_eq!(answer["head"], head);
    let evidence = answer["evidence"].as_array().unwrap();
    assert_eq!(evidence[0]["checked"], true);
    assert_eq!(evidence[1]["checked"], true);
    assert_eq!(evidence[2]["checked"], false);
    let rows = stores.verdicts(None, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].project, "app");
    assert_eq!(rows[0].subject_kind, "issue");
    assert_eq!(rows[0].subject_id, "12");
    assert_eq!(rows[0].run_id, "r");
    assert_eq!(rows[0].head, head);
    assert!(rows[0].evidence.contains("\"checked\":false"));
}

#[tokio::test]
async fn a_remaining_part_refuses_and_keeps_nothing() {
    let (rig, stores) = synced().await;
    let head = main_head(&rig);
    let refused = rig
        .refused(
            "no_change_needed",
            call(
                &json!([{"commit": head}]),
                &json!(["the retry path still drops the error"]),
            ),
        )
        .await;
    assert!(refused.contains("still needs a change"), "{refused}");
    assert_eq!(kept(&stores), 0);
}

#[tokio::test]
async fn issue_and_pull_numbers_alone_are_refused() {
    let (rig, stores) = synced().await;
    let refused = rig
        .refused(
            "no_change_needed",
            call(&json!([{"issue": 9}, {"pull": 10}]), &json!([])),
        )
        .await;
    assert!(refused.contains("no handle checked"), "{refused}");
    assert_eq!(kept(&stores), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn each_wrong_handle_stays_unchecked() {
    let (rig, stores) = synced().await;
    // A commit of the checkout that is not on `main`, and a link at HEAD.
    std::os::unix::fs::symlink("lib.rs", rig.checkout().join("src/link.rs")).unwrap();
    checkout_git(&rig, &["add", "src/link.rs"]);
    checkout_git(&rig, &["commit", "-q", "-m", "local"]);
    let local = checkout_git(&rig, &["rev-parse", "HEAD"]);
    let refused = rig
        .refused(
            "no_change_needed",
            call(
                &json!([
                    {"commit": local.trim()},
                    {"commit": "deadbeefdeadbeef"},
                    {"path": "src/missing.rs"},
                    {"path": "src/lib.rs", "line": 3},
                    {"path": "src", "line": 1},
                    {"path": "src/link.rs"},
                ]),
                &json!([]),
            ),
        )
        .await;
    for why in [
        "not on the base branch",
        "not a commit of the checkout",
        "not in the tree of HEAD",
        "the file has 2 lines",
        "a folder has no lines",
        "a link",
    ] {
        assert!(refused.contains(why), "{why}: {refused}");
    }
    assert_eq!(kept(&stores), 0);
}

#[tokio::test]
async fn a_folder_and_a_last_line_with_no_feed_check() {
    let (rig, _stores) = synced().await;
    let answer = rig
        .ok(
            "no_change_needed",
            call(
                &json!([{"path": "src"}, {"path": "docs/guide.md", "line": 3}]),
                &json!([]),
            ),
        )
        .await;
    assert_eq!(answer["concluded"], true);
}

#[tokio::test]
async fn a_project_that_is_not_checked_out_is_refused() {
    let (rig, stores) = verdict_rig();
    let refused = rig
        .refused(
            "no_change_needed",
            call(&json!([{"path": "src/lib.rs"}]), &json!([])),
        )
        .await;
    assert!(refused.contains("project_sync"), "{refused}");
    assert_eq!(kept(&stores), 0);
}

#[tokio::test]
async fn a_house_key_in_the_summary_is_refused() {
    let (rig, stores) = synced().await;
    let mut input = call(&json!([{"path": "src/lib.rs"}]), &json!([]));
    input["summary"] = json!("the key sk-live-0123456789 works");
    let refused = rig.refused("no_change_needed", input).await;
    assert!(refused.contains("house key"), "{refused}");
    assert_eq!(kept(&stores), 0);
}

#[tokio::test]
async fn project_status_shows_the_verdicts() {
    let (rig, _stores) = synced().await;
    rig.ok(
        "no_change_needed",
        call(&json!([{"path": "src/lib.rs", "line": 1}]), &json!([])),
    )
    .await;
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    let verdicts = status["no_change_verdicts"].as_array().unwrap();
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0]["subject"], "issue 12");
    assert_eq!(verdicts[0]["superseded"], false);
}

#[tokio::test]
async fn a_push_of_the_same_run_supersedes_the_verdict() {
    let (rig, stores) = synced().await;
    rig.ok(
        "no_change_needed",
        call(&json!([{"path": "src/lib.rs", "line": 1}]), &json!([])),
    )
    .await;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [{"path": "src/lib.rs", "old": "fn b() {}", "new": "fn b() { }"}]}),
    )
    .await;
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "late-fix", "message": "Fix the rest"}),
    )
    .await;
    assert!(stores.verdicts(None, 1).unwrap()[0].superseded);
}

#[test]
fn without_the_store_the_tool_is_not_offered() {
    let rig = rig_with(false, &[], |config| config, |projects| projects);
    assert!(!rig.has("no_change_needed"));
    let (rig, _stores) = verdict_rig();
    assert!(rig.has("no_change_needed"));
}

#[test]
fn the_description_states_the_rule() {
    assert!(DESCRIPTION.contains("success, not a refusal"));
    assert!(DESCRIPTION.contains("`remaining`"));
    assert!(DESCRIPTION.contains("partial fix"));
}

#[test]
fn lines_count_a_last_line_with_no_feed() {
    assert_eq!(lines_of(b""), 0);
    assert_eq!(lines_of(b"a"), 1);
    assert_eq!(lines_of(b"a\n"), 1);
    assert_eq!(lines_of(b"a\nb"), 2);
}

#[cfg(feature = "self-debug")]
#[test]
fn the_tick_words_name_each_standing_verdict() {
    let verdict = |subject: &str, superseded: bool| littleguy_stores::verdicts::Verdict {
        id: 1,
        project: String::from("app"),
        subject_kind: String::from("issue"),
        subject_id: subject.to_owned(),
        reason: String::from("already_fixed"),
        evidence: String::from("[]"),
        head: String::from("abc"),
        summary: String::from("s"),
        run_id: String::from("r"),
        at_ms: 0,
        superseded,
    };
    assert_eq!(concluded(&[]), None);
    assert_eq!(concluded(&[verdict("1", true)]), None);
    assert_eq!(
        concluded(&[verdict("1", false), verdict("2", true), verdict("3", false)]).as_deref(),
        Some(
            "concluded: no change needed (already_fixed) for issue 1 in app, \
             no change needed (already_fixed) for issue 3 in app"
        )
    );
}
