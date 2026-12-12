use super::*;
use crate::refine::tests::refine;

fn active() -> ProfileOverlay {
    serde_json::from_str(r#"{"system": "Be kind.", "guardrails": "No lists.", "max_steps": 4}"#)
        .unwrap()
}

/// An overlay with tool guidance. The test harness has no tools, so the
/// store refuses it, and only the pure functions read it.
fn guided() -> ProfileOverlay {
    ProfileOverlay {
        tool_guidance: std::collections::BTreeMap::from([(
            String::from("recall"),
            String::from("Search first."),
        )]),
        ..active()
    }
}

#[tokio::test]
async fn an_edit_changes_only_the_prompt_parts() {
    // The proposer also tries to raise the bound and change the model.
    let (refine, script) =
        refine(&[r#"{"system": "Be kind. Answer in one line.", "max_steps": 9, "model": "big"}"#]);
    let base = active();
    let edit = refine
        .edit(&base, "Cause: answers run long.")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(edit.system.as_deref(), Some("Be kind. Answer in one line."));
    assert_eq!(edit.max_steps, Some(4), "the bound stays");
    assert_eq!(edit.model, None, "the model stays");
    assert_eq!(edit.guardrails, None, "the proposer dropped them");
    let sent = format!("{:?}", script.requests()[0].messages);
    assert!(sent.contains("Fix only the cause below"), "{sent}");
    assert!(sent.contains("answers run long"), "{sent}");
    // Nothing is stored until a run has a winner.
    assert_eq!(refine.list().await.unwrap().1.len(), 0);
}

#[tokio::test]
async fn an_edit_equal_to_the_base_is_none() {
    let (refine, _) = refine(&[r#"{"system": "Be kind.", "guardrails": "No lists."}"#]);
    assert_eq!(refine.edit(&active(), "cause").await.unwrap(), None);
}

#[tokio::test]
async fn a_reply_that_is_not_json_is_retried_then_refused() {
    let (refine, script) = refine(&["no", "still no", "nope"]);
    let error = refine.edit(&active(), "cause").await.unwrap_err();
    assert!(error.to_string().contains("no valid edit"), "{error}");
    assert_eq!(script.requests().len(), 3);
}

#[tokio::test]
async fn the_winner_waits_for_the_owner() {
    let (refine, _) = refine(&[]);
    let version = refine.store_winner(&active()).await.unwrap();
    let (pointer, entries) = refine.list().await.unwrap();
    assert_eq!(pointer.active, None);
    assert_eq!(entries[0].version, version);
    assert_eq!(entries[0].author, format!("operator:{PROPOSER_ID}"));
}

#[tokio::test]
async fn the_prompt_length_counts_every_prompt_part() {
    let (refine, _) = refine(&[]);
    // "Be kind." 8 + "No lists." 9 + "Search first." 13.
    assert_eq!(refine.prompt_chars(&guided()), 30);
    // With no system prompt, the profile's counts: "be brief" is 8.
    assert_eq!(refine.prompt_chars(&ProfileOverlay::default()), 8);
    assert_eq!(
        refine.active_overlay().await.unwrap(),
        ProfileOverlay::default()
    );
}

#[tokio::test]
async fn a_trial_overlay_runs_with_the_active_skills() {
    let (refine, _) = refine(&[]);
    let version = refine.use_overlay(active()).await.unwrap();
    assert_eq!(refine.list().await.unwrap().0.active, Some(version));
    assert_eq!(refine.active_overlay().await.unwrap(), active());
}

#[tokio::test]
async fn ask_returns_the_text_of_the_answer() {
    let (refine, script) = refine(&["[]"]);
    assert_eq!(refine.ask("sys", "user").await.unwrap(), "[]");
    assert_eq!(script.requests()[0].messages.len(), 2);
}

#[test]
fn the_control_keeps_all_but_the_prompt_parts() {
    let control = control_of(&guided());
    assert!(!has_prompt_edit(&control));
    assert_eq!(control.tool_guidance.len(), 0);
    assert_eq!(control.max_steps, Some(4));
    assert!(has_prompt_edit(&active()));
}
