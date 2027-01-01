use super::*;

fn searches(script: &str) -> Vec<Search> {
    of_script(script)
        .into_iter()
        .filter_map(|act| match act {
            Move::Searches(search) => Some(search),
            _ => None,
        })
        .collect()
}

/// The names that the searches of `script` look for.
fn names(script: &str) -> Vec<String> {
    searches(script).iter().flat_map(Search::symbols).collect()
}

fn one(script: &str) -> Search {
    let mut found = searches(script);
    assert_eq!(found.len(), 1, "{script}: {found:?}");
    found.remove(0)
}

#[test]
fn a_search_of_files_is_a_move() {
    for script in [
        "rg route_gate",
        "rg -n route_gate crates",
        "grep -rn route_gate .",
        "grep -r route_gate",
        "grep -rn \"route_gate\" crates/ | head -20",
        "cd crates && grep -n 'route_gate' src/lib.rs",
        "git grep -n route_gate",
        "git --no-pager -C crates grep route_gate",
        "/usr/bin/rg route_gate",
        "LANG=C grep -rn route_gate src 2>/dev/null",
        "timeout 20 rg route_gate",
        "if rg -q route_gate; then echo yes; fi",
        "bash -lc 'rg -n route_gate crates'",
        "find . -name '*.rs' -exec grep -n route_gate {} +",
        "find . -name '*.rs' | xargs grep -n route_gate",
        "echo $(rg -l route_gate)",
        "ls\n# a comment\nrg \\\n  route_gate",
        "rg -g '*.rs' -A 3 -C2 --type rust route_gate",
        "grep -rnA3 route_gate src",
        "grep --include=*.rs --exclude-dir target -rn route_gate .",
        "rg -ne route_gate",
        "rg --regexp=route_gate",
        "rg -- route_gate",
    ] {
        assert_eq!(names(script), ["route_gate"], "{script}");
    }
}

#[test]
fn a_filter_of_output_is_no_search_of_files() {
    for script in [
        "cargo test | grep route_gate",
        "cargo test 2>&1 | grep -n route_gate",
        "cargo test |& rg route_gate",
        "cat log |\n  grep route_gate",
        "cat log | rg route_gate -",
        "grep route_gate",
    ] {
        assert_eq!(searches(script), [], "{script}");
    }
}

#[test]
fn a_command_that_only_mentions_grep_is_no_search() {
    for script in [
        "echo 'grep route_gate src'",
        "echo rg route_gate",
        "cat <<'EOF' > run.sh\ngrep -rn route_gate src\nEOF\n",
        "cat <<EOF\nrg route_gate",
        "# grep -rn route_gate src",
        "git log --grep route_gate",
        "rg --files src",
        "rg -f patterns.txt src",
        "rg -v route_gate src",
        "grep -rn",
        "grep -e",
        "find . -name route_gate",
        "xargs echo",
        "",
        "'",
        "\\",
    ] {
        assert_eq!(searches(script), [], "{script}");
    }
}

#[test]
fn a_command_after_a_here_document_counts() {
    assert_eq!(
        names("cat <<-EOF > notes\n  rg not_this\n  EOF\nrg route_gate"),
        ["route_gate"]
    );
}

#[test]
fn each_command_of_a_script_counts() {
    let found = searches("rg one_name src; rg two_name crates/a crates/b & wait");
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].patterns, ["two_name"]);
    assert_eq!(found[1].paths, ["crates/a", "crates/b"]);
}

#[test]
fn a_quoted_pattern_stays_in_one_piece() {
    let found = one(r#"grep -rn "fn a_b\|fn c_d" src"#);
    assert_eq!(found.patterns, [r"fn a_b\|fn c_d"]);
    assert_eq!(found.symbols(), ["a_b", "c_d"]);
    assert_eq!(one(r#"rg "say \"hi\" \w""#).patterns, [r#"say "hi" \w"#]);
}

#[test]
fn a_pattern_names_a_symbol() {
    for (pattern, name) in [
        ("route_gate", "route_gate"),
        ("SpannedTool", "SpannedTool"),
        ("getUser", "getUser"),
        ("MAX_NAME", "MAX_NAME"),
        ("_private_one", "_private_one"),
        (r"fn route_gate\(", "route_gate"),
        ("fn pick", "pick"),
        ("pub(crate) struct Guard", "Guard"),
        (r"\bSpannedTool\b", "SpannedTool"),
        (r"^\s*pub async fn\s+pick[(<]", "pick"),
        ("gate::pick", "gate::pick"),
        ("crate::gate::pick", "gate::pick"),
        ("route_gate::", "route_gate"),
        (r"self\.route_gate\(", "route_gate"),
        ("class HttpClient:", "HttpClient"),
    ] {
        assert_eq!(symbol::in_pattern(pattern), [name], "{pattern}");
    }
}

#[test]
fn plain_text_names_no_symbol() {
    for pattern in [
        "error",
        "Guard",
        "TODO",
        "connection refused",
        "the route_gate function",
        "Cargo.toml",
        "my_file.rs",
        "impl Tool for SpannedTool",
        "fn ",
        "a_",
        "__",
        "::",
        "12_000",
        "",
        "[a-z_]+",
        r"\d+",
        "naïve_name",
        "https://example.com",
    ] {
        assert_eq!(symbol::in_pattern(pattern), [""; 0], "{pattern}");
    }
    let long = format!("a_{}", "b".repeat(200));
    assert_eq!(symbol::in_pattern(&long), [""; 0]);
}

#[test]
fn a_name_comes_once() {
    assert_eq!(names("rg 'a_b|a_b|c_d'"), ["a_b", "c_d"]);
}

#[test]
fn a_search_of_logs_and_text_reaches_no_code() {
    for script in [
        "grep route_gate /tmp/out.log",
        "grep route_gate Cargo.lock",
        "rg route_gate docs/a.md ./README.md",
        "rg route_gate ./target/debug",
    ] {
        assert!(!one(script).in_code(), "{script}");
    }
    assert!(one("rg route_gate").in_code());
    assert!(one("rg route_gate README.md src").in_code());
}

#[test]
fn each_call_is_a_call_and_says_what_it_does() {
    use serde_json::json;

    let moves = |tool: &str, input: Value| of_call(tool, &input).split_off(1);
    assert_eq!(
        of_call("recall", &json!({"query": "x"})),
        [Move::Calls("recall".into())]
    );
    assert_eq!(
        moves("grep_files", json!({"pattern": "a b", "path": "notes"})),
        [Move::Searches(Search {
            patterns: vec!["a b".into()],
            paths: vec!["notes".into()],
        })]
    );
    assert_eq!(
        moves("project_read", json!({"project": "app", "path": "src"})),
        [Move::Reads("src".into())]
    );
    assert_eq!(
        moves("write_file", json!({"path": "a.md", "content": ""})),
        [Move::Edits("a.md".into())]
    );
    // Two edits of one file are one move.
    let edits = json!({"edits": [{"path": "a"}, {"path": "b"}, {"path": "a"}, {}]});
    for tool in ["project_edit", "editor_edit"] {
        assert_eq!(
            moves(tool, edits.clone()),
            [Move::Edits("a".into()), Move::Edits("b".into())]
        );
    }
    let search = json!({"command": "rg", "args": ["-n", "route_gate", "src"]});
    let found = moves("editor_run", search);
    assert_eq!(found[0], Move::Runs("rg -n route_gate src".into()));
    assert!(matches!(&found[1], Move::Searches(search) if search.symbols() == ["route_gate"]));
    assert_eq!(
        moves("editor_run", json!({"command": "make"})),
        [Move::Runs("make".into())]
    );
    let ran = json!({"exit_code": 2, "timed_out": false, "output": "no rule"});
    assert_eq!(
        outcome(&ran),
        Some(Outcome {
            failed: true,
            output: "no rule".into()
        })
    );
    let script = json!({"runtime": "bash", "code": "cd app && rg -n route_gate\ncargo  'test'"});
    for tool in ["run_code", "start_job"] {
        let found = moves(tool, script.clone());
        assert_eq!(found[0], Move::Runs("cd app".into()));
        assert_eq!(found[1], Move::Runs("rg -n route_gate".into()));
        assert!(matches!(&found[2], Move::Searches(search) if search.symbols() == ["route_gate"]));
        assert_eq!(found[3], Move::Runs("cargo test".into()));
    }
    let none: [Move; 0] = [];
    assert_eq!(
        moves(
            "run_code",
            json!({"runtime": "python", "code": "import os"})
        ),
        none
    );
    assert_eq!(moves("read_file", json!({"path": 3})), none);
}

#[test]
fn the_result_of_a_script_says_how_it_ended() {
    use serde_json::json;

    let remote = |code: i64, timed_out: bool| json!({"exit_code": code, "timed_out": timed_out, "stdout": "a", "stderr": "b"});
    let local = |status: Value| json!({"status": status, "stdout": "a\n", "stderr": "b"});
    for (result, failed) in [
        (remote(0, false), false),
        (remote(101, false), true),
        (remote(124, true), true),
        (local(json!({"kind": "exited", "code": 0})), false),
        (local(json!({"kind": "exited", "code": 1})), true),
        (local(json!({"kind": "signaled", "signal": 9})), true),
        (local(json!({"kind": "timed_out"})), true),
    ] {
        assert_eq!(
            outcome(&result),
            Some(Outcome {
                failed,
                output: "a\nb".into()
            }),
            "{result}"
        );
    }
    assert_eq!(outcome(&json!({"path": "a", "status": "ok"})), None);
    assert_eq!(outcome(&json!("text")), None);
}
