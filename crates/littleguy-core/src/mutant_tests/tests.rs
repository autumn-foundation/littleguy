use std::collections::{BTreeMap, BTreeSet};

use super::{Target, TestFile, TestName, Written, crate_of};

const OLD: &str = "use super::*;\n\n#[test]\nfn adds() {\n    assert_eq!(add(2, 3), 5);\n}\n\n\
                   #[tokio::test(\n    flavor = \"multi_thread\"\n)]\nasync fn waits() {\n    \
                   wait().await;\n}\n";

fn written(path: &str, fork: &str, head: &str) -> Written {
    Written::of(&[TestFile { path, fork, head }])
}

fn names(tests: &[TestName]) -> Vec<&str> {
    tests.iter().map(|test| test.name.as_str()).collect()
}

#[test]
fn a_new_test_is_added_and_a_changed_one_is_edited() {
    let head = OLD.replace("wait().await", "wait_long().await")
        + "\n/// Ten.\n#[test]\nfn big_starts() {\n    if true {\n        big(11);\n    }\n}\n";
    let found = written("src/calc/tests.rs", OLD, &head);
    assert_eq!(names(&found.added), ["big_starts"]);
    assert_eq!(names(&found.edited), ["waits"]);
    assert_eq!(found.added[0].module.as_deref(), Some("calc"));
    assert!(found.words.contains("big") && found.words.contains("wait_long"));
    // The words of a test that stays say nothing of the branch.
    assert!(!found.words.contains("add"));
}

#[test]
fn a_helper_a_comment_a_move_or_a_new_name_writes_no_test() {
    for head in [
        format!("{OLD}\nfn helper() {{\n    big(1);\n}}\n"),
        format!("{OLD}\n#[cfg(test)]\nfn helper() {{\n    big(1);\n}}\n"),
        OLD.replace("#[test]", "// Why.\n#[test]"),
        format!("{OLD}\n#[test]\n#[ignore = \"live\"]\nfn live() {{\n    big(1);\n}}\n"),
        OLD.replace("fn adds()", "fn adds_two()"),
    ] {
        assert!(written("src/a/tests.rs", OLD, &head).is_empty(), "{head}");
    }
    let moved = Written::of(&[
        TestFile {
            path: "src/a/tests.rs",
            fork: OLD,
            head: "",
        },
        TestFile {
            path: "src/b/tests.rs",
            fork: "",
            head: OLD,
        },
    ]);
    assert!(moved.is_empty(), "{moved:?}");
}

#[test]
fn a_copy_of_a_test_that_stays_is_a_new_test() {
    let head = format!("{OLD}\n#[test]\nfn again() {{\n    assert_eq!(add(2, 3), 5);\n}}\n");
    assert_eq!(names(&written("t.rs", OLD, &head).added), ["again"]);
}

#[test]
fn a_test_on_one_line_or_in_a_macro_is_found() {
    let head = "#[test]\nfn one() { assert!(x()); }\nproptest! {\n    #[test]\n    \
                fn two(a in 0..9) {\n        y(a);\n    }\n}\n";
    let found = written("tests/it/calc.rs", "", head);
    assert_eq!(names(&found.added), ["one", "two"]);
    assert_eq!(found.added[0].module.as_deref(), Some("calc"));
}

/// The run looks for a test by this. Without it, a test of the same name in
/// another file could stand in for it.
#[test]
fn a_test_knows_its_module() {
    for (path, module, root) in [
        ("src/calc/tests.rs", Some("calc"), false),
        ("crates/a/src/calc/tests/mod.rs", Some("calc"), false),
        ("src/calc/tests/case.rs", Some("case"), false),
        ("src/calc_tests.rs", Some("calc"), false),
        ("src/tests.rs", None, true),
        ("tests/run.rs", Some("run"), true),
        ("crates/a/tests/it/main.rs", Some("it"), true),
        (
            "crates/a/tests/it/claim_db_tests.rs",
            Some("claim_db"),
            false,
        ),
    ] {
        let found = written(path, "", "#[test]\nfn one() {}\n");
        let test = &found.added[0];
        assert_eq!(
            (test.module.as_deref(), test.root),
            (module, root),
            "{path}"
        );
    }
}

#[test]
fn the_target_holds_only_the_binaries_of_the_tests() {
    let files: BTreeSet<String> = [
        "Cargo.toml",
        "crates/a/Cargo.toml",
        "crates/a/src/lib.rs",
        "crates/a/src/calc/tests.rs",
        "crates/a/tests/integration/mod.rs",
        "crates/a/tests/integration/db.rs",
        "crates/a/tests/other/main.rs",
        "crates/a/tests/other/x.rs",
        "crates/a/tests/plain.rs",
        "crates/a/tests/odd/x.rs",
    ]
    .map(String::from)
    .into();
    assert_eq!(
        crate_of("crates/a/tests/odd/x.rs", &files).as_deref(),
        Some("crates/a/")
    );
    let manifest = "[package]\nname = \"a\"\n[[test]]\nname = \"it\"\n\
                    path = \"tests/integration/mod.rs\"\n";
    let manifests = BTreeMap::from([(String::from("crates/a/"), manifest.to_owned())]);
    for (path, arg) in [
        ("crates/a/src/calc/tests.rs", "--lib"),
        ("crates/a/tests/integration/db.rs", "--test=it"),
        ("crates/a/tests/other/x.rs", "--test=other"),
        ("crates/a/tests/plain.rs", "--test=plain"),
        ("crates/a/tests/odd/x.rs", "--tests"),
    ] {
        let target = Target::of(&[path], &files, &manifests);
        assert_eq!(target.packages, ["a"], "{path}");
        assert_eq!(target.args, [arg], "{path}");
    }
}
