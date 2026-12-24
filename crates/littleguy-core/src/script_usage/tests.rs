use proptest::prelude::*;

use super::{Arg, Exit, Usage, check, line, names_exit, refusal};

fn arg(name: &str, pattern: &str, required: bool) -> Arg {
    Arg {
        name: name.to_owned(),
        pattern: pattern.to_owned(),
        required,
    }
}

fn walk() -> Usage {
    Usage {
        args: vec![
            arg("repo", "[a-z0-9-]+/[a-z0-9-]+", true),
            arg("depth", "[0-9]{1,2}", false),
        ],
        exits: vec![
            Exit {
                code: 0,
                meaning: String::from("walked"),
            },
            Exit {
                code: 3,
                meaning: String::from("no such repo"),
            },
        ],
    }
}

fn args(given: &[&str]) -> Vec<String> {
    given.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn a_call_that_fits_passes() {
    assert_eq!(check(&walk(), &args(&["acme/app"])), Ok(()));
    assert_eq!(check(&walk(), &args(&["acme/app", "12"])), Ok(()));
}

#[test]
fn too_few_or_too_many_arguments_are_refused_with_the_line() {
    let error = check(&walk(), &[]).unwrap_err();
    assert!(
        error.contains("1 to 2") && error.contains("<repo> [depth]"),
        "{error}"
    );
    assert!(check(&walk(), &args(&["a/b", "1", "x"])).is_err());
}

#[test]
fn a_pattern_matches_the_whole_argument() {
    let error = check(&walk(), &args(&["acme/app; rm -rf /"])).unwrap_err();
    assert!(error.contains("`repo` must match"), "{error}");
    assert!(check(&walk(), &args(&["acme/app", "123"])).is_err());
}

#[test]
fn a_bad_usage_is_refused() {
    assert_eq!(refusal(&walk()), None);
    assert_eq!(refusal(&Usage::default()), None);
    let mut order = walk();
    order.args.push(arg("late", "x", true));
    assert!(refusal(&order).unwrap().contains("required ones first"));
    let mut twice = walk();
    twice.args[1].name = String::from("repo");
    assert!(refusal(&twice).unwrap().contains("two arguments"));
    let mut broken = walk();
    broken.args[0].pattern = String::from("(");
    assert!(refusal(&broken).unwrap().contains("does not compile"));
    // A pattern that would close the wrapper group and match outside the
    // anchors is refused, and a call never sees it.
    let escape = Usage {
        args: vec![arg("repo", "foo)|(?:bar", true)],
        exits: Vec::new(),
    };
    assert!(refusal(&escape).unwrap().contains("does not compile"));
    assert!(check(&escape, &[String::from("foobaz")]).is_err());
    let mut exits = walk();
    exits.exits[1].code = 0;
    assert!(refusal(&exits).unwrap().contains("declared twice"));
    let mut silent = walk();
    silent.exits[0].meaning = String::from(" ");
    assert!(refusal(&silent).unwrap().contains("needs a meaning"));
}

/// Issue 344: a comment of `(?x)` runs to the end of its line, so it must
/// not take in the end of the wrapper.
#[test]
fn a_pattern_that_ends_in_a_comment_matches_the_whole_argument() {
    for pattern in ["(?x)a#", "(?x) a # the letter"] {
        let usage = Usage {
            args: vec![arg("letter", pattern, true)],
            exits: Vec::new(),
        };
        assert_eq!(refusal(&usage), None, "{pattern}");
        assert_eq!(check(&usage, &args(&["a"])), Ok(()), "{pattern}");
        for given in ["ab", "ba", "a\n", ""] {
            assert!(check(&usage, &args(&[given])).is_err(), "{given:?}");
        }
    }
    // A `#` outside `(?x)` is a plain character.
    let plain = Usage {
        args: vec![arg("tag", "a#", true)],
        exits: Vec::new(),
    };
    assert_eq!(check(&plain, &args(&["a#"])), Ok(()));
    assert!(check(&plain, &args(&["a#\n"])).is_err());
}

#[test]
fn the_line_and_the_exits_read_as_declared() {
    assert_eq!(line(&walk()), "<repo> [depth]");
    assert_eq!(line(&Usage::default()), "no arguments");
    assert!(names_exit(&walk(), 3));
    assert!(!names_exit(&walk(), 2));
    assert!(!names_exit(&walk(), -1));
}

#[test]
fn a_required_field_defaults_to_true() {
    let read: Usage = serde_json::from_str(r#"{"args": [{"name": "a", "pattern": "x"}]}"#).unwrap();
    assert!(read.args[0].required);
}

proptest! {
    /// A call passes exactly when its count is in range and each argument
    /// is all digits, for a usage of digit patterns.
    #[test]
    fn check_is_the_plain_reading(required in 0_usize..4, optional in 0_usize..4, given in proptest::collection::vec("[0-9a]{1,3}", 0..9)) {
        let usage = Usage {
            args: (0..required + optional)
                .map(|n| arg(&format!("a{n}"), "[0-9]+", n < required))
                .collect(),
            exits: Vec::new(),
        };
        prop_assert_eq!(refusal(&usage), None);
        let fits = given.len() >= required
            && given.len() <= required + optional
            && given.iter().all(|arg| arg.chars().all(|c| c.is_ascii_digit()));
        prop_assert_eq!(check(&usage, &given).is_ok(), fits);
    }
}
