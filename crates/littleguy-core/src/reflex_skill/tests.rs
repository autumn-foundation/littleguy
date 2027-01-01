use super::*;
use crate::moves::{Move, Outcome};
use crate::reflex_rules::{Expect, Then};

fn body(block: &str) -> String {
    format!("# Fix linking\n\nSteps.\n\n```reflexes\n{block}\n```\n\nMore.")
}

const FAILS: &str = "[[reflex]]\nname = 'linker'\nwhen = { move = 'fails', command = 'cargo *' }";

#[test]
fn a_skill_with_no_block_brings_no_reflex() {
    for text in [
        "",
        "Steps.\n\n```sh\ncargo build\n```",
        "Write `reflexes` well.",
    ] {
        assert_eq!(of_skill("fix", text), Ok(Vec::new()), "{text}");
    }
}

#[test]
fn a_reflex_with_no_then_names_its_skill() {
    let rules = of_skill("fix-linking", &body(FAILS)).unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name, "fix-linking/linker");
    assert_eq!(rules[0].then, Then::Skill("fix-linking".into()));
    assert_eq!(rules[0].expect, Expect::Loads("fix-linking".into()));
    let failed = Outcome {
        failed: true,
        output: String::new(),
    };
    let made = Move::Runs("cargo build".into());
    assert!(rules[0].when.matches(&made, Some(&failed)));
}

#[test]
fn a_reflex_can_say_a_fixed_text_with_an_aim() {
    let text = format!("{FAILS}\nthen = {{ say = 'Read it.' }}\nexpect = {{ move = 'edits' }}");
    let rules = of_skill("fix", &body(&text)).unwrap();
    assert_eq!(rules[0].then, Then::Say("Read it.".into()));
}

#[test]
fn a_block_in_another_fence_is_an_example() {
    let text = format!("````markdown\n{}\n````", body("not toml ="));
    assert_eq!(of_skill("fix", &text), Ok(Vec::new()));
    // The fence of another character does not close it either.
    let text = format!("~~~\n{}\n~~~\n{}", body("not toml ="), body(FAILS));
    assert_eq!(of_skill("fix", &text).unwrap().len(), 1);
}

#[test]
fn a_block_that_cannot_mean_what_it_says_is_refused() {
    let five: String = (0..5)
        .map(|at| FAILS.replace("linker", &format!("r{at}")) + "\n")
        .collect();
    for (text, reason) in [
        (body(""), "holds no"),
        (body("[[reflex]"), "`reflexes` block"),
        (
            body(&format!("{FAILS}\nthen = {{ ask = {{ tool = 'x' }} }}")),
            "only `say`",
        ),
        (
            body(&format!("{FAILS}\nthen = {{ skill = 'other' }}")),
            "only `say`",
        ),
        (
            body(&format!("{FAILS}\nthen = {{ say = 'x' }}")),
            "need an `expect`",
        ),
        (body(&format!("{FAILS}\nonce = true")), "once"),
        (body(&FAILS.replace("fails", "sings")), "sings"),
        (body(&format!("{FAILS}\n{FAILS}")), "two reflexes"),
        (body(&five), "at most 4"),
        (
            format!("{}\n{}", body(FAILS), body(FAILS)),
            "one such block",
        ),
        (format!("```reflexes\n{FAILS}"), "does not close"),
    ] {
        let error = of_skill("fix", &text).unwrap_err();
        assert!(error.contains(reason), "{error} / {reason}");
    }
}
