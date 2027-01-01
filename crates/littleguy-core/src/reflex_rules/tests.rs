use proptest::prelude::*;

use super::*;
use crate::moves::Search;

#[derive(Debug, Deserialize)]
struct File {
    reflex: Vec<RawReflex>,
}

fn parse(text: &str) -> Result<Vec<Reflex>, String> {
    let file: File = toml::from_str(text).map_err(|error| error.to_string())?;
    reflexes(file.reflex)
}

const AIM: &str = "expect_none = { move = 'searches' }";

fn one(when: &str, then: &str) -> Reflex {
    let text =
        format!("[[reflex]]\nname = \"r\"\nwhen = {{ {when} }}\nthen = {{ {then} }}\n{AIM}\n");
    parse(&text).unwrap().remove(0)
}

fn refused(rule: &str) -> String {
    parse(&format!("[[reflex]]\n{rule}\n")).unwrap_err()
}

fn runs(command: &str) -> Move {
    Move::Runs(command.into())
}

fn ended(failed: bool, output: &str) -> Outcome {
    Outcome {
        failed,
        output: output.into(),
    }
}

fn search(pattern: &str, path: &str) -> Move {
    Move::Searches(Search {
        patterns: vec![pattern.into()],
        paths: vec![path.into()],
    })
}

fn values(made: Move) -> Values {
    Values {
        subjects: "route_gate act".into(),
        repo: "owner/app".into(),
        made: Some(made),
    }
}

#[test]
fn a_failed_link_names_its_skill() {
    let text = "[[reflex]]\nname = 'linker-fails'\n\
                when = { move = 'fails', command = 'cargo *', output = 'linking with .* failed' }\n\
                then = { skill = 'fix-linking' }";
    let reflex = parse(text).unwrap().remove(0);
    let when = &reflex.when;
    let link = "error: linking with `cc` failed";
    assert!(when.needs_outcome());
    assert!(when.matches(&runs("cargo build"), Some(&ended(true, link))));
    assert!(!when.matches(&runs("cargo build"), Some(&ended(false, link))));
    assert!(!when.matches(&runs("cargo build"), Some(&ended(true, "error[E0308]"))));
    assert!(!when.matches(&runs("make"), Some(&ended(true, link))));
    assert!(!when.matches(&runs("cargo build"), None));
    assert_eq!(reflex.then, Then::Skill("fix-linking".into()));
    assert_eq!(reflex.expect, Expect::Loads("fix-linking".into()));
    assert!(reflex.expect.wants_it());
}

#[test]
fn a_command_with_an_output_need_not_fail() {
    // `cargo test | tail` ends with 0 when a test fails.
    let reflex = one("move = 'runs', output = 'FAILED'", "say = 'x'");
    assert!(reflex.when.needs_outcome());
    assert!(
        reflex
            .when
            .matches(&runs("cargo test"), Some(&ended(false, "1 FAILED")))
    );
    assert!(!one("move = 'runs'", "say = 'x'").when.needs_outcome());
}

#[test]
fn a_search_for_a_name_has_the_names_as_subjects() {
    let names = one("move = 'searches', symbol = true", "say = 'x'").when;
    let made = search("route_gate|SkillCode", "src");
    assert!(names.matches(&made, None));
    assert_eq!(names.subjects(&made), ["route_gate", "SkillCode"]);
    for other in [search("plain words", "src"), search("route_gate", "a.log")] {
        assert!(!names.matches(&other, None), "{other:?}");
        let rule = one("move = 'searches', symbol = false", "say = 'x'").when;
        assert!(rule.matches(&other, None));
        assert_eq!(rule.subjects(&other).len(), 1);
    }
    let both = one(
        "move = 'searches', pattern = '^S', path = 'src*'",
        "say = 'x'",
    );
    assert!(both.when.matches(&search("SkillCode", "src/a.rs"), None));
    assert!(!both.when.matches(&search("SkillCode", "docs"), None));
    assert!(!both.when.matches(&search("fetch", "src"), None));
}

#[test]
fn each_other_move_matches_by_its_field() {
    for (rule, fits, misses) in [
        (
            "move = 'reads', path = '*.rs'",
            Move::Reads("a.rs".into()),
            Move::Edits("a.rs".into()),
        ),
        (
            "move = 'edits', path = 'docs/*'",
            Move::Edits("docs/a.md".into()),
            Move::Edits("src/a.rs".into()),
        ),
        (
            "move = 'calls', tool = 'docs__*'",
            Move::Calls("docs__find".into()),
            Move::Calls("recall".into()),
        ),
        ("move = 'runs'", runs("ls"), Move::Reads("ls".into())),
    ] {
        let when = one(rule, "say = 'x'").when;
        assert!(when.matches(&fits, None), "{rule}");
        assert!(!when.matches(&misses, None), "{rule}");
        assert_eq!(when.subjects(&fits).len(), 1);
    }
}

#[test]
fn a_rule_names_the_tools_that_it_can_meet() {
    for (rule, meets, misses) in [
        ("move = 'searches'", "run_code", "project_read"),
        ("move = 'searches'", "grep_files", "recall"),
        ("move = 'reads'", "project_read", "run_code"),
        ("move = 'edits'", "project_edit", "project_read"),
        ("move = 'runs'", "start_job", "grep_files"),
        ("move = 'fails'", "run_code", "start_job"),
        ("move = 'calls', tool = 're*'", "recall", "now"),
    ] {
        let when = one(rule, "say = 'x'").when;
        assert!(when.can_meet(meets), "{rule} {meets}");
        assert!(!when.can_meet(misses), "{rule} {misses}");
    }
}

/// The reader of calls and the check of a tool are two lists. A tool in only
/// the first one would never get its reflex.
#[test]
fn each_call_that_makes_a_move_can_meet_its_rule() {
    use serde_json::json;
    let edits = json!({"edits": [{"path": "a"}]});
    let script = json!({"runtime": "bash", "code": "rg route_gate"});
    for (tool, input) in [
        ("grep_files", json!({"pattern": "a"})),
        ("read_file", json!({"path": "a"})),
        ("project_read", json!({"path": "a"})),
        ("editor_read", json!({"path": "a"})),
        ("write_file", json!({"path": "a"})),
        ("delete_file", json!({"path": "a"})),
        ("project_edit", edits.clone()),
        ("editor_edit", edits),
        ("run_code", script.clone()),
        ("start_job", script),
        (
            "editor_run",
            json!({"command": "rg", "args": ["route_gate"]}),
        ),
    ] {
        let moves = crate::moves::of_call(tool, &input);
        assert!(moves.len() > 1, "{tool}");
        for made in &moves[1..] {
            let kind = match made {
                Move::Searches(_) => "searches",
                Move::Reads(_) => "reads",
                Move::Edits(_) => "edits",
                Move::Runs(_) => "runs",
                Move::Calls(_) => "calls",
            };
            let when = one(&format!("move = '{kind}'"), "say = 'x'").when;
            assert!(when.can_meet(tool), "{tool} {kind}");
        }
    }
    let fails = one("move = 'fails'", "say = 'x'").when;
    assert!(fails.can_meet("editor_run"));
}

#[test]
fn an_ask_takes_its_arguments_from_the_call() {
    let reflex = one(
        "move = 'searches', symbol = true",
        "ask = { tool = 'index__look', with = { names = '{symbols}', repo = '{repo}' } }",
    );
    assert!(reflex.needs_repo());
    let Then::Ask(ask) = &reflex.then else {
        panic!("the reflex asks")
    };
    let sent = values(search("route_gate", "src")).ask(ask);
    assert_eq!(sent["names"], "route_gate act");
    assert_eq!(sent["repo"], "owner/app");
}

#[test]
fn a_rule_that_cannot_mean_what_it_says_is_refused() {
    let say = format!("then = {{ say = 'x' }}\n{AIM}");
    for (rule, reason) in [
        (
            format!("name = 'A'\nwhen = {{ move = 'runs' }}\n{say}"),
            "a name is",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'reads', output = 'x' }}\n{say}"),
            "no `output`",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'reads', command = 'x' }}\n{say}"),
            "no `command`",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'calls' }}\n{say}"),
            "needs a `tool`",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'runs', times = 0 }}\n{say}"),
            "`times`",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'runs', colour = 1 }}\n{say}"),
            "colour",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'reads', path = '' }}\n{say}"),
            "`path`",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'fails', output = '(' }}\n{say}"),
            "`output`",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'fails', output = '(\\w{{99}}){{99}}' }}\n{say}"),
            "`output`",
        ),
        (
            "name = 'a'\nwhen = { move = 'runs' }\nthen = { say = 'x', skill = 'b' }".into(),
            "exactly one",
        ),
        (
            "name = 'a'\nwhen = { move = 'runs' }\nthen = { }".into(),
            "exactly one",
        ),
        (
            "name = 'a'\nwhen = { move = 'runs' }\nthen = { skill = 'B C' }".into(),
            "no name of a skill",
        ),
        (
            "name = 'a'\nwhen = { move = 'runs' }\nthen = { say = 'x' }".into(),
            "need an `expect`",
        ),
        (
            "name = 'a'\nwhen = { move = 'runs' }\nthen = { ask = { tool = ' ' } }".into(),
            "names no tool",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'runs' }}\nthen = {{ say = '{{path}}' }}\n{AIM}"),
            "no value",
        ),
        (
            format!(
                "name = 'a'\nwhen = {{ move = 'searches' }}\nthen = {{ say = '{{symbols}}' }}\n{AIM}"
            ),
            "no value",
        ),
        (
            format!("name = 'a'\nwhen = {{ move = 'runs' }}\n{say}\nexpect = {{ move = 'runs' }}"),
            "both `expect`",
        ),
        (
            "name = 'a'\nwhen = { move = 'runs' }\nthen = { say = 'x' }\n\
             expect = { move = 'runs', times = 2 }"
                .into(),
            "unknown field `times`",
        ),
    ] {
        let why = refused(&rule);
        assert!(why.contains(reason), "{rule}\n{why}");
    }
    let long = "x".repeat(MAX_TEXT_CHARS + 1);
    let rule = format!("name = 'a'\nwhen = {{ move = 'runs' }}\nthen = {{ say = '{long}' }}");
    assert!(refused(&rule).contains("characters"));
}

#[test]
fn a_list_has_a_limit_and_no_name_twice() {
    let rule = |name: usize| {
        format!(
            "[[reflex]]\nname = 'r{name}'\nwhen = {{ move = 'runs' }}\nthen = {{ skill = 'x' }}\n"
        )
    };
    let why = parse(&rule(1).repeat(2)).unwrap_err();
    assert!(why.contains("two reflexes"), "{why}");
    let many: String = (0..=MAX_REFLEXES).map(rule).collect();
    assert!(parse(&many).unwrap_err().contains("at most"));
}

#[test]
fn a_text_takes_the_arguments_and_never_the_output() {
    let text = "Look up {pattern} in {path} of {repo}, not {output}.";
    assert_eq!(
        values(search("a\n{path}", "src")).say(text),
        "Look up a {path} in src of owner/app, not {output}."
    );
    assert_eq!(values(runs("ls")).say("{command}!"), "ls!");
}

#[test]
fn an_output_is_read_from_its_end() {
    let early = one("move = 'fails', output = 'early'", "say = 'x'").when;
    let late = one("move = 'fails', output = 'late$'", "say = 'x'").when;
    let output = format!("early{}late", "é".repeat(MAX_OUTPUT_BYTES));
    assert!(!early.matches(&runs("x"), Some(&ended(true, &output))));
    assert!(late.matches(&runs("x"), Some(&ended(true, &output))));
}

#[test]
fn a_rule_reads_as_a_sentence() {
    for (rule, words) in [
        (
            "move = 'searches', symbol = true, path = 'src'",
            "searches the code for a name in `src`",
        ),
        ("move = 'edits', times = 3", "changes a file, 3 times"),
        (
            "move = 'fails', command = 'cargo *', output = 'E0308'",
            "runs `cargo *` in a script that fails, and the output matches `E0308`",
        ),
        ("move = 'calls', tool = 'now'", "calls `now`"),
    ] {
        assert_eq!(one(rule, "say = 'x'").when.words(), words);
    }
    let ask = |with: &str| {
        one(
            "move = 'runs'",
            &format!("ask = {{ tool = 't', with = {{ a = '{with}' }} }}"),
        )
    };
    assert_eq!(ask("1").then.words(), "gets the answer of `t`");
    // Each part of a reflex is in its words, so a change is a new version.
    assert_ne!(ask("1").words(), ask("2").words());
}

#[test]
fn a_glob_covers_the_whole_text() {
    for (rule, text, fits) in [
        ("cargo *", "cargo build", true),
        ("cargo *", "xcargo build", false),
        ("*.rs", "src/a.rs", true),
        ("*.rs", "src/a.rs.bak", false),
        ("a*b*c", "a-b-b-c", true),
        ("a*a", "a", false),
        ("*", "", true),
        ("x", "x", true),
        ("x", "xy", false),
    ] {
        assert_eq!(glob(rule, text), fits, "{rule} {text}");
    }
}

proptest! {
    #[test]
    fn a_glob_agrees_with_its_regex(rule in "[ab*é]{0,8}", text in "[abé]{0,10}") {
        let whole = rule.split('*').map(regex::escape).collect::<Vec<_>>().join(".*");
        let regex = Regex::new(&format!("^{whole}$")).unwrap();
        prop_assert_eq!(glob(&rule, &text), regex.is_match(&text));
    }

    #[test]
    fn a_said_text_keeps_its_bound(pattern in "\\PC{0,900}", words in "[a-z ]{1,500}") {
        let said = values(search(&pattern, "src")).say(&format!("x{words}{{pattern}}"));
        prop_assert!(said.chars().count() <= MAX_TEXT_CHARS);
        prop_assert!(!said.contains('\n'));
    }
}
