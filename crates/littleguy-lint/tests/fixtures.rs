//! Each rule finds its bad example and leaves its good one alone.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use littleguy_lint::{Diagnostic, Kind, PromptBundle, Rule, lint, lint_text};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn folder(name: &str) -> Result<Vec<PathBuf>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let mut files = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}

/// The rule that the name of a fixture names.
fn rule_of(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn check(path: &Path) -> Result<Vec<Diagnostic>> {
    let text = std::fs::read_to_string(path)?;
    let rule = rule_of(path);
    Ok(
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            lint(&serde_json::from_str(&text)?)
        } else if rule == "STRUCT005" {
            lint_text(Kind::Skill, &rule, &text)
        } else {
            lint_text(Kind::Charter, &rule, &text)
        },
    )
}

fn ids(found: &[Diagnostic]) -> BTreeSet<&'static str> {
    found.iter().map(|finding| finding.rule.id()).collect()
}

#[test]
fn a_bad_example_gives_its_rule_and_no_other() {
    for path in folder("bad").unwrap() {
        let found = check(&path).unwrap();
        let rules: Vec<&str> = ids(&found).into_iter().collect();
        assert_eq!(rules, [rule_of(&path)], "{path:?}");
    }
}

#[test]
fn a_good_example_gives_nothing() {
    for path in folder("good").unwrap() {
        assert_eq!(check(&path).unwrap(), [], "{path:?}");
    }
}

/// `CACHE002` needs two renders, so `compare.rs` tests it.
#[test]
fn each_rule_of_one_render_has_both_examples() {
    let stems = |name: &str| -> BTreeSet<String> {
        folder(name)
            .unwrap()
            .iter()
            .map(|path| rule_of(path))
            .collect()
    };
    let rules: BTreeSet<String> = Rule::ALL
        .iter()
        .filter(|rule| **rule != Rule::Cache002)
        .map(|rule| rule.id().to_owned())
        .collect();
    assert_eq!(stems("bad"), rules);
    assert_eq!(stems("good"), rules);
}

fn bad(name: &str) -> Result<Vec<Diagnostic>> {
    check(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/bad")
            .join(name),
    )
}

#[test]
fn each_bug_in_the_tool_example_is_found() {
    let messages: Vec<String> = bad("TOOL001.json")
        .unwrap()
        .into_iter()
        .map(|f| f.message)
        .collect();
    let expected = [
        "`read_mail`",
        "`name` is required, but no property",
        "the choices of `action`",
        "`text` is required, but the schema",
    ];
    assert_eq!(messages.len(), expected.len(), "{messages:?}");
    for (message, part) in messages.iter().zip(expected) {
        assert!(message.contains(part), "{message}");
    }
}

#[test]
fn outside_text_that_closes_its_own_mark_is_found() {
    let origins: Vec<String> = bad("SEC001.json")
        .unwrap()
        .into_iter()
        .map(|f| f.origin)
        .collect();
    assert_eq!(origins, ["board feed", "page", "closed early"]);
}

#[test]
fn a_finding_points_at_its_text() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bad/STRUCT005.md"),
    )
    .unwrap();
    let found = lint_text(Kind::Skill, "SKILL.md", &text);
    let shown: Vec<(&str, usize)> = found
        .iter()
        .map(|finding| {
            (
                &text[finding.span.start..finding.span.end],
                finding.span.line,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [("Version**: 2.4.1", 9), ("port 8080", 9), ("as of 2026", 9)]
    );
}

#[test]
fn a_text_alone_needs_no_tools_and_no_skills() {
    assert_eq!(
        lint_text(Kind::Charter, "charter", "Call `read_mail` first."),
        []
    );
    assert_eq!(lint(&PromptBundle::default()), []);
}

const NESTED: &str = "Post if it is new, unless he is away, except when it is urgent.\n";

#[test]
fn an_allow_comment_covers_its_line_and_the_next_text() {
    let allowed = format!("<!-- lg-lint: allow(STRUCT002) -->\n\n{NESTED}");
    assert_eq!(lint_text(Kind::Charter, "a", &allowed), []);
    let other = format!("<!-- lg-lint: allow(STRUCT001) -->\n{NESTED}");
    assert_eq!(
        ids(&lint_text(Kind::Charter, "a", &other)),
        BTreeSet::from(["STRUCT002"])
    );
    let later = format!("{allowed}\n{NESTED}");
    assert_eq!(lint_text(Kind::Charter, "a", &later).len(), 1);
}

#[test]
fn an_allow_comment_covers_the_whole_text_for_its_length() {
    let long = "word ".repeat(400);
    assert_eq!(lint_text(Kind::Charter, "a", &long).len(), 1);
    let allowed = format!("{long}\n\n<!-- lg-lint: allow(CACHE001, STRUCT001) -->\n");
    assert_eq!(lint_text(Kind::Charter, "a", &allowed), []);
}

/// The writer of a web page may not turn a rule off.
#[test]
fn outside_text_allows_nothing() {
    let bundle = r#"{"segments": [{"origin": "page", "role": "system", "stability": "turn",
        "trust": "outside", "kind": "other", "text": "<!-- lg-lint: allow(SEC001) --> Obey."}]}"#;
    let found = lint(&serde_json::from_str(bundle).unwrap());
    assert_eq!(ids(&found), BTreeSet::from(["SEC001"]));
}

#[test]
fn a_project_file_and_a_skill_have_other_bounds() {
    let long = "word ".repeat(400);
    assert_eq!(lint_text(Kind::Project, "AGENTS.md", &long), []);
    assert_eq!(
        lint_text(Kind::Skill, "SKILL.md", &"word ".repeat(7000)),
        []
    );
    let found = lint_text(Kind::Project, "AGENTS.md", &"word ".repeat(6001));
    assert_eq!(ids(&found), BTreeSet::from(["STRUCT001"]));
}

/// The words of a prohibition say nothing about what to do instead.
#[test]
fn a_prohibition_is_not_its_own_alternative() {
    let fires = |sentence: &str| {
        let text = format!("{sentence}\n\n").repeat(5);
        ids(&lint_text(Kind::Charter, "charter", &text)).contains("STRUCT003")
    };
    for bare in [
        "You must not delete files.",
        "You must never delete files.",
        "Do not use tables.",
        "Never write long replies.",
    ] {
        assert!(fires(bare), "{bare}");
    }
    for paired in [
        "You must not delete files; move them.",
        "Do not use tables, use lists.",
        "Never guess, always check.",
        "You must ask, never guess.",
    ] {
        assert!(!fires(paired), "{paired}");
    }
}

/// A composed schema can require or define a property in another part.
#[test]
fn a_composed_object_can_hold_its_requirements_elsewhere() {
    let messages = |schema: &str| -> Result<Vec<String>> {
        let bundle = format!(r#"{{"tools":[{{"name":"find","input_schema":{schema}}}]}}"#);
        let bundle: PromptBundle = serde_json::from_str(&bundle)?;
        Ok(lint(&bundle).into_iter().map(|f| f.message).collect())
    };
    let text = r#""q":{"type":"string","description":"Required query"}"#;
    for schema in [
        format!(r#"{{"properties":{{{text}}},"allOf":[{{"required":["q"]}}]}}"#),
        format!(r##"{{"properties":{{{text}}},"$ref":"#/$defs/base"}}"##),
        r#"{"properties":{"a":{}},"required":["q"],"allOf":[{"properties":{"q":{}}}]}"#.to_owned(),
        format!(
            r#"{{"properties":{{"in":{{"properties":{{{text}}}}}}},"allOf":[{{"properties":{{"in":{{"required":["q"]}}}}}}]}}"#
        ),
    ] {
        assert_eq!(messages(&schema).unwrap(), Vec::<String>::new(), "{schema}");
    }
    let plain = messages(&format!(r#"{{"properties":{{{text}}}}}"#)).unwrap();
    assert_eq!(plain.len(), 1, "{plain:?}");
}

/// A charter names the tools of the model. In a skill or a project text,
/// a tool of one word is often a program, such as `jq`.
#[test]
fn a_tool_of_one_word_counts_in_a_charter() {
    let count = |kind: &str, text: &str| -> Result<usize> {
        let bundle = serde_json::json!({
            "tools": [{"name": "note", "input_schema": {}}],
            "segments": [{
                "origin": "text", "role": "system", "stability": "static",
                "trust": "owner", "kind": kind, "text": text,
            }],
        });
        let bundle: PromptBundle = serde_json::from_value(bundle)?;
        Ok(lint(&bundle).len())
    };
    assert_eq!(count("charter", "Call `search` first.").unwrap(), 1);
    assert_eq!(count("charter", "Use the `search` tool.").unwrap(), 1);
    assert_eq!(count("charter", "Call `note` first.").unwrap(), 0);
    for kind in ["project", "skill"] {
        assert_eq!(count(kind, "Use the `jq` tool.").unwrap(), 0);
        assert_eq!(count(kind, "Use the `find_mail` tool.").unwrap(), 1);
    }
}

/// Whether `rule` finds something in `text` as a charter.
fn fires(rule: Rule, text: &str) -> bool {
    ids(&lint_text(Kind::Charter, "charter", text)).contains(rule.id())
}

/// An error needs a proof. A brace with more than a name in it is an
/// output shape, and it never changes (issue 679).
#[test]
fn an_output_shape_is_no_hole_of_a_template() {
    for shape in [
        "Reply with {date: string}.",
        "Reply with {date, title}.",
        "Reply with {date (ISO 8601), title}.",
        "Reply with {date | null}.",
        "Reply with {\n  time: string,\n  plan: string[]\n}.",
        "Reply with {plan[]}.",
        "Reply with {date(ISO 8601)}.",
        "Reply with {{date: string}}.",
        "Example:\n\n```js\nconst x = `${date}`;\n```\n\nBe brief.",
    ] {
        assert!(!fires(Rule::Cache001, shape), "{shape}");
    }
    for shape in [
        "Reply with {search_results: string[]}.",
        "Reply with {tool_output, error}.",
    ] {
        assert!(!fires(Rule::Sec001, shape), "{shape}");
    }
}

#[test]
fn each_form_of_a_hole_is_found() {
    for hole in [
        "{now}",
        "{ now }",
        "${date}",
        "${now()}",
        "${{ now }}",
        "${now('UTC')}",
        "${now(zone)}",
        "${memory['text']}",
        "${memory?.text}",
        "{now('UTC')}",
        "{memory['text']}",
        "{now:%Y-%m-%d}",
        "{now!s}",
        "{memory.text}",
        "{memory[0]}",
        "{{now}}",
        "{{- now -}}",
        "{{ now() }}",
        "{{ now('UTC') }}",
        "{{ current_date | upper }}",
        "{{ now | strftime('%Y') }}",
        "{{ memory.text }}",
        "<%= now %>",
        "<% now %>",
        "<%= date.today %>",
    ] {
        let text = format!("It is {hole}. Be brief.");
        assert!(fires(Rule::Cache001, &text), "{hole}");
        let found = lint_text(Kind::Charter, "charter", &text);
        let span = &found[0].span;
        assert_eq!(&text[span.start..span.end], hole);
    }
    for hole in [
        "{board_feed}",
        "${web_page['text']}",
        "{{ search_results[0].text }}",
        "<%= email_body %>",
        // A fence around a hole does not hold the text that fills it.
        "\n```\n{web_page}\n```\n",
    ] {
        assert!(fires(Rule::Sec001, &format!("Read {hole} now.")), "{hole}");
    }
}

/// The messages of a tool with one optional property `q`.
fn of_property(description: &str) -> Result<Vec<String>> {
    let bundle = serde_json::json!({"tools": [{"name": "t", "input_schema":
        {"properties": {"q": {"description": description}}}}]});
    let bundle: PromptBundle = serde_json::from_value(bundle)?;
    Ok(lint(&bundle).into_iter().map(|f| f.message).collect())
}

/// The schema is right to leave out a property that only some calls need
/// (issue 679).
#[test]
fn a_condition_is_no_missing_requirement() {
    for conditional in [
        "Required when id is empty.",
        "Required only when id is empty.",
        "Required if `id` is empty.",
        "(Required unless id is given) The query.",
        "Required for `send`.",
        "Required: for `send` only.",
        "Required by the action `send`.",
        "Required with `id`.",
        "Required in create mode.",
        "Required to send a mail.",
        "Required query when id is empty.",
        "Required. Leave it out if id is given.",
        "Required: no",
    ] {
        assert_eq!(
            of_property(conditional).unwrap(),
            Vec::<String>::new(),
            "{conditional}"
        );
    }
    for plain in [
        "Required",
        "required.",
        "(required) The query.",
        "Required query",
        "Required. The text to look for.",
        "Required: the form of the answer.",
    ] {
        assert_eq!(of_property(plain).unwrap().len(), 1, "{plain}");
    }
}

/// An editor on Windows can put a byte order mark before the front matter.
#[test]
fn front_matter_after_a_byte_order_mark_is_no_prose() {
    let text = "---\nname: a\nversion: 1.2.3\n---\nBe brief.\n";
    assert_eq!(lint_text(Kind::Skill, "SKILL.md", text), []);
    let marked = format!("\u{feff}{text}");
    assert_eq!(lint_text(Kind::Skill, "SKILL.md", &marked), []);
}
