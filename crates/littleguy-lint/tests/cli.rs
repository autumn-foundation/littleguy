//! The `lg-lint` binary, as a shell or CI runs it.
#![cfg(feature = "cli")]

use std::path::Path;
use std::process::{Command, Output};

fn run(args: &[&str]) -> std::io::Result<Output> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    Command::new(env!("CARGO_BIN_EXE_lg-lint"))
        .args(args)
        .current_dir(fixtures)
        .output()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn an_error_exits_with_1_and_a_warning_with_0() {
    let bad = run(&["check", "bad/CACHE001.md"]).unwrap();
    assert_eq!(bad.status.code(), Some(1));
    let text = stdout(&bad);
    assert!(
        text.starts_with("bad/CACHE001.md:1: error [CACHE001]"),
        "{text}"
    );
    assert!(text.ends_with("1 errors, 0 warnings\n"), "{text}");
    assert_eq!(
        run(&["check", "bad/STRUCT002.md"]).unwrap().status.code(),
        Some(0)
    );
}

#[test]
fn json_holds_the_rule_the_span_and_the_evidence() {
    let output = run(&[
        "check",
        "bad/STRUCT005.md",
        "--as",
        "skill",
        "--format",
        "json",
    ])
    .unwrap();
    let found: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(found[0]["rule"], "STRUCT005");
    assert_eq!(found[0]["severity"], "warn");
    assert_eq!(found[0]["span"]["line"], 9);
    assert!(
        found[0]["evidence"]
            .as_str()
            .unwrap()
            .contains("2611.22525")
    );
}

#[test]
fn a_folder_gives_its_prompt_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills/deploy");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::create_dir_all(dir.path().join("target")).unwrap();
    let text = "Runs on port 8080.\n";
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    std::fs::write(skill.join("notes.md"), text).unwrap();
    std::fs::write(dir.path().join("target/SKILL.md"), text).unwrap();
    let output = run(&["check", dir.path().to_str().unwrap()]).unwrap();
    assert!(
        stdout(&output).ends_with("0 errors, 1 warnings\n"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn compare_reads_two_bundles() {
    let same = run(&["compare", "good/TOOL001.json", "good/TOOL001.json"]).unwrap();
    assert_eq!(same.status.code(), Some(0));
    let other = run(&["compare", "good/CACHE001.json", "good/TOOL001.json"]).unwrap();
    assert_eq!(other.status.code(), Some(1));
}

#[test]
fn a_file_that_does_not_read_exits_with_2() {
    for args in [
        &["check", "no-such-file.md"][..],
        &["check", "bad"],
        &["compare", "bad/CACHE001.md", "bad/CACHE001.md"],
    ] {
        let output = run(args).unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("lg-lint: "));
    }
}

/// `lg-lint check . | head -1` closes the pipe. The command ends as `lg`
/// does, with no panic text (issue 680).
#[test]
fn a_reader_that_goes_ends_the_command_quietly() {
    for format in ["text", "json"] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let bad = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bad/CACHE001.md");
        let output = Command::new(env!("CARGO_BIN_EXE_lg-lint"))
            .args(["check", "--format", format])
            .arg(bad)
            .stdout(writer)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{format}");
        assert_eq!(output.status.code(), Some(141), "{format}");
    }
}

/// A raw API request holds a prompt that the linter would not read, so it
/// must not pass (issue 680).
#[test]
fn json_of_another_shape_does_not_pass() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("request.json");
    for (body, part) in [
        (
            r#"{"system":"Now: {now}. Be brief.","messages":[]}"#,
            "`system`",
        ),
        (r#"{"tools":[],"messages":[]}"#, "`messages`"),
    ] {
        std::fs::write(&file, body).unwrap();
        let output = run(&["check", file.to_str().unwrap()]).unwrap();
        assert_eq!(output.status.code(), Some(2), "{body}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("is not a prompt bundle"), "{error}");
        assert!(error.contains(part), "{error}");
    }
    let tool = r#"{"tools":[{"name":"t","input_schema":{},"cache_control":{}}]}"#;
    std::fs::write(&file, tool).unwrap();
    let output = run(&["check", file.to_str().unwrap()]).unwrap();
    assert_eq!(output.status.code(), Some(0), "a tool may hold more keys");
}

/// Many projects keep their skills in `.claude/skills`. The rest of a
/// hidden folder can hold whole copies of the repository, such as
/// `.claude/worktrees` (issue 680).
#[test]
fn a_hidden_folder_gives_its_own_files_and_its_skills() {
    let dir = tempfile::tempdir().unwrap();
    let text = "Runs on port 8080.\n";
    for folder in [
        ".claude/skills/deploy",
        ".agents/skills/deploy",
        ".claude/worktrees/a/skills/deploy",
        ".git/deploy",
    ] {
        let folder = dir.path().join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), text).unwrap();
    }
    let long = "word ".repeat(6001);
    std::fs::write(dir.path().join(".claude/CLAUDE.md"), long).unwrap();
    let output = run(&["check", dir.path().to_str().unwrap()]).unwrap();
    let text = stdout(&output);
    assert!(text.ends_with("0 errors, 3 warnings\n"), "{text}");
    assert!(
        !text.contains("worktrees") && !text.contains(".git"),
        "{text}"
    );
}
