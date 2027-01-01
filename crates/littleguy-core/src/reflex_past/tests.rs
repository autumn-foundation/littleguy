use serde_json::json;

use super::*;
use crate::moves::of_call;

fn rule(text: &str) -> Reflex {
    let text = format!("owner = 'mark'\n[[reflex]]\nname = 'r'\n{text}");
    crate::Config::parse(&text).unwrap().reflex.remove(0)
}

/// A call of `run_code` with `code`, which ended as `outcome` says.
fn script(code: &str, outcome: Option<(bool, &str)>) -> PastCall {
    PastCall {
        moves: of_call("run_code", &json!({"runtime": "bash", "code": code})),
        outcome: outcome.map(|(failed, output)| Outcome {
            failed,
            output: output.to_owned(),
        }),
        loads: None,
        in_repo: false,
    }
}

fn load(skill: &str) -> PastCall {
    PastCall {
        loads: Some(skill.to_owned()),
        ..script("", None)
    }
}

#[test]
fn a_rule_speaks_at_the_first_call_that_makes_its_move() {
    let rule = rule(
        "when = { move = 'fails', command = 'cargo *', output = 'linking' }\n\
         then = { skill = 'link' }",
    );
    let calls = [
        script("cargo test", Some((false, "linking"))),
        script("make", Some((true, "linking"))),
        script("cargo build", Some((true, "error: linking failed"))),
        script("cargo test", Some((true, "linking"))),
    ];
    assert_eq!(speaks(&rule, &calls), Some((2, "cargo build".into())));
    assert_eq!(speaks(&rule, &calls[..2]), None);
    assert_eq!(speaks(&rule, &[script("cargo test", None)]), None);
}

#[test]
fn only_a_call_that_can_match_needs_its_result() {
    let fails = rule("when = { move = 'fails', command = 'cargo *' }\nthen = { skill = 'x' }");
    assert!(script("cargo test", None).needs_outcome(&fails));
    assert!(!script("make", None).needs_outcome(&fails));
    let runs = rule("when = { move = 'runs', command = 'cargo *' }\nthen = { skill = 'x' }");
    assert!(!script("cargo test", None).needs_outcome(&runs));
    // A result that another rule asked for changes nothing for this one.
    let both = [script("cargo test", Some((true, "")))];
    assert!(speaks(&runs, &both).is_some());
}

#[test]
fn a_run_that_loaded_the_skill_gets_no_word_of_it() {
    let rule = rule("when = { move = 'runs', command = 'make' }\nthen = { skill = 'x' }");
    let make = script("make", None);
    assert_eq!(speaks(&rule, &[load("x"), make.clone()]), None);
    assert!(speaks(&rule, &[load("y"), make.clone()]).is_some());
    assert!(speaks(&rule, &[make, load("x")]).is_some());
}

#[test]
fn a_rule_counts_its_times_on_one_subject() {
    let rule = rule(
        "when = { move = 'edits', times = 2 }\nthen = { say = 'Step back.' }\n\
         expect = { move = 'runs' }",
    );
    let edit = |path: &str| PastCall {
        moves: of_call("write_file", &json!({"path": path})),
        ..script("", None)
    };
    assert_eq!(speaks(&rule, &[edit("a"), edit("b")]), None);
    let twice = [edit("a"), edit("b"), edit("a")];
    assert_eq!(speaks(&rule, &twice), Some((2, "a".into())));
}

#[test]
fn a_rule_with_the_repository_needs_a_project() {
    let rule = rule(
        "when = { move = 'runs' }\nthen = { say = 'Look in {repo}.' }\n\
         expect = { move = 'reads' }",
    );
    let mut call = script("make", None);
    assert_eq!(speaks(&rule, std::slice::from_ref(&call)), None);
    call.in_repo = true;
    assert!(speaks(&rule, &[call]).is_some());
}
