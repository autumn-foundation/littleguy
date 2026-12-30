use autumn_harvest_agent::{RunId, ToolContext};
use littleguy_stores::metaskill_edits::{METASKILL, WAITING, edit_of_run};
use littleguy_stores::skill_drafts::DraftEvals;

use super::*;

fn context(call: &str) -> ToolContext {
    ToolContext::new(RunId::new("run-1"), call.to_owned())
}

const OWN: &str = r#"[{"task":"Plan a trip.","checks":[{"contains":"budget"}]}]"#;

fn input(section: &str, text: &str) -> Value {
    json!({
        "section": section,
        "text": text,
        "null_hypothesis": "Task skills check once.",
        "evals": serde_json::from_str::<Value>(OWN).unwrap(),
    })
}

/// Stores with `kept` kept skills of two cases each, and a skills folder.
fn setup(kept: usize) -> (tempfile::TempDir, Arc<SqliteStores>, SkillsDir) {
    let dir = tempfile::tempdir().unwrap();
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    for n in 0..kept {
        let cases = format!(
            r#"[{{"task":"First of {n}.","checks":[{{"contains":"a"}}]}},{{"task":"Second of {n}.","checks":[{{"contains":"b"}}]}}]"#
        );
        let draft = stores
            .add_skill_draft(
                &format!("k{n}"),
                &format!("skill-{n}"),
                "Do it.",
                "1. Do.",
                DraftEvals {
                    null_hypothesis: "By hand.",
                    evals: &cases,
                },
                1,
            )
            .unwrap();
        assert!(stores.accept_skill_draft(draft, 2).unwrap());
    }
    let skills = SkillsDir::default();
    skills.set(Some(dir.path().to_path_buf()));
    (dir, stores, skills)
}

#[tokio::test]
async fn an_edit_is_kept_with_its_own_and_the_kept_cases() {
    let (_dir, stores, skills) = setup(7);
    let tool = tool(&stores, &skills);
    let answer = tool
        .execute(
            input("check the result", "Run each check twice."),
            &context("c1"),
        )
        .await
        .unwrap();
    assert_eq!(answer["section"], "Check the result");
    assert_eq!(answer["kept_cases"], MAX_KEPT_CASES);
    let id = answer["metaskill_edit"].as_i64().unwrap();
    let edit = stores.metaskill_edit(id).unwrap().unwrap();
    assert_eq!(edit.status, WAITING);
    assert_eq!(edit.body, "Run each check twice.");
    let in_use = crate::metaskill::load(skills.get().unwrap().as_path()).unwrap();
    assert_eq!(edit.base, in_use.digest);
    let sections = littleguy_core::metaskill::parse(&edit.text).unwrap();
    assert!(
        sections
            .iter()
            .any(|section| section.body == "Run each check twice.")
    );
    let run = stores.next_eval_run().unwrap().unwrap();
    assert_eq!(run.subject, METASKILL);
    assert_eq!(edit_of_run(&run.name), Some(id));
    let cases: Vec<EvalCase> = serde_json::from_str(&run.evals).unwrap();
    assert_eq!(cases.len(), 1 + MAX_KEPT_CASES);
    assert_eq!(cases[0].task, "Plan a trip.");
    // The first case of each of the 7 skills, then the second ones.
    assert_eq!(cases[1].task, "First of 0.");
    assert_eq!(cases[8].task, "Second of 0.");
    // A retry answers with the kept edit.
    let again = tool
        .execute(input("Check the result", "Something else."), &context("c1"))
        .await
        .unwrap();
    assert_eq!(again["metaskill_edit"], id);
    assert_eq!(stores.metaskill_edits(10).unwrap().len(), 1);
}

#[tokio::test]
async fn an_edit_that_breaks_a_rule_is_refused() {
    let (_dir, stores, skills) = setup(0);
    let tool = tool(&stores, &skills);
    let refused = |input: Value, call: &'static str| {
        let tool = Arc::clone(&tool);
        async move {
            let error = tool.execute(input, &context(call)).await.unwrap_err();
            assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
            error.to_string()
        }
    };
    let error = refused(input("Write a poem", "x"), "c1").await;
    assert!(error.contains("not a section"), "{error}");
    let error = refused(input("Repair once", "Edit src/main.rs once."), "c2").await;
    assert!(error.contains("path or a file"), "{error}");
    let starting = littleguy_core::metaskill::parse(crate::metaskill::STARTING).unwrap();
    let same = &starting[5].body;
    let error = refused(input(starting[5].heading, same), "c3").await;
    assert!(error.contains("already says that"), "{error}");
    let mut no_evals = input("Repair once", "Retry once with a new tool.");
    no_evals["evals"] = json!([]);
    let error = refused(no_evals, "c4").await;
    assert!(error.contains("evals"), "{error}");
    let mut contradicts = input("Repair once", "Retry once with a new tool.");
    contradicts["evals"] = json!([
        {"task": "Reply OK", "checks": [{"contains": "OK"}, {"absent": "ok"}]},
    ]);
    let error = refused(contradicts, "c5").await;
    assert!(
        error.contains("case 1: check 1 requires text forbidden by check 2"),
        "{error}"
    );
    assert_eq!(stores.metaskill_edits(10).unwrap(), Vec::new());
    assert!(stores.next_eval_run().unwrap().is_none());
}
