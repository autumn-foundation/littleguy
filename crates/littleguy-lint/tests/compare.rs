//! Two renders of one prompt: what breaks the provider cache.

use littleguy_lint::{Diagnostic, PromptBundle, Rule, compare};
use serde_json::json;

const A: &str = r#"{"type":"object","properties":{"q":{"type":"string"}}}"#;
const A_REORDERED: &str = r#"{"properties":{"q":{"type":"string"}},"type":"object"}"#;
const B: &str = r#"{"type":"object"}"#;

fn render(charter: &str, tools: &[(&str, &str)]) -> serde_json::Result<PromptBundle> {
    let tools: Vec<String> = tools
        .iter()
        .map(|(name, schema)| format!(r#"{{"name":"{name}","input_schema":{schema}}}"#))
        .collect();
    let part = |origin: &str, stability: &str, text: &str| {
        json!({"origin": origin, "role": "system", "stability": stability,
               "trust": "owner", "kind": "other", "text": text})
    };
    let segments = json!([
        part("charter", "static", charter),
        part("memory", "volatile", charter)
    ]);
    let text = format!(r#"{{"segments":{segments},"tools":[{}]}}"#, tools.join(","));
    serde_json::from_str(&text)
}

fn rules(found: &[Diagnostic]) -> Vec<Rule> {
    found.iter().map(|finding| finding.rule).collect()
}

#[test]
fn the_same_prompt_twice_gives_nothing() {
    let one = render("Be kind.", &[("a", A), ("b", B)]).unwrap();
    assert_eq!(compare(&one, &one.clone()), []);
}

#[test]
fn a_static_part_that_changes_is_found_at_the_change() {
    let found = compare(
        &render("Is é 16:18", &[]).unwrap(),
        &render("Is é 16:19", &[]).unwrap(),
    );
    assert_eq!(rules(&found), [Rule::Cache001]);
    assert_eq!(found[0].origin, "charter", "the memory may change");
    assert_eq!(&"Is é 16:19"[found[0].span.start..], "9");
}

#[test]
fn tools_in_another_order_are_found() {
    let found = compare(
        &render("x", &[("a", A), ("b", B)]).unwrap(),
        &render("x", &[("b", B), ("a", A)]).unwrap(),
    );
    assert_eq!(rules(&found), [Rule::Cache002]);
    assert!(
        found[0].message.contains("`b` is where `a` was"),
        "{found:?}"
    );
}

#[test]
fn a_new_tool_is_no_unstable_order() {
    let found = compare(
        &render("x", &[("b", B)]).unwrap(),
        &render("x", &[("a", A), ("b", B)]).unwrap(),
    );
    assert_eq!(found, []);
}

#[test]
fn a_schema_with_its_keys_in_another_order_is_found() {
    let found = compare(
        &render("x", &[("a", A)]).unwrap(),
        &render("x", &[("a", A_REORDERED)]).unwrap(),
    );
    assert_eq!(rules(&found), [Rule::Cache002]);
    assert!(found[0].message.contains("its bytes changed"), "{found:?}");
}

#[test]
fn a_tool_with_another_schema_is_found() {
    let found = compare(
        &render("x", &[("a", A)]).unwrap(),
        &render("x", &[("a", B)]).unwrap(),
    );
    assert_eq!(rules(&found), [Rule::Cache002]);
    assert!(found[0].message.contains("definition"), "{found:?}");
}

#[test]
fn static_parts_in_another_order_are_found() {
    let part = |origin: &str| {
        json!({"origin": origin, "role": "system", "stability": "static",
               "trust": "owner", "kind": "other", "text": origin})
    };
    let render = |order: [&str; 2]| -> PromptBundle {
        serde_json::from_value(json!({"segments": order.map(part)})).unwrap()
    };
    let found = compare(
        &render(["charter", "project"]),
        &render(["project", "charter"]),
    );
    assert_eq!(rules(&found), [Rule::Cache001]);
    assert!(
        found[0]
            .message
            .contains("`project` is where `charter` was"),
        "{found:?}"
    );
}

/// A part that moves from the system prompt to a user message is another
/// request, even with the same text (issue 671).
#[test]
fn a_static_part_with_another_role_is_found() {
    let render = |role: &str, stability: &str, text: &str| -> PromptBundle {
        serde_json::from_value(json!({"segments": [
            {"origin": "charter", "role": role, "stability": stability,
             "trust": "owner", "kind": "other", "text": text}
        ]}))
        .unwrap()
    };
    let first = render("system", "static", "Be kind.");
    let found = compare(&first, &render("user", "static", "Be kind."));
    assert_eq!(rules(&found), [Rule::Cache001]);
    assert_eq!(found[0].origin, "charter");
    assert!(
        found[0].message.contains("from `system` to `user`"),
        "{found:?}"
    );
    let both = compare(&first, &render("user", "static", "Be nice."));
    assert_eq!(rules(&both), [Rule::Cache001, Rule::Cache001]);
    assert_eq!(compare(&first, &render("user", "turn", "Be kind.")), []);
}
