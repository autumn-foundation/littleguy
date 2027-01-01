//! `eg risk` through a stand-in binary: a script that prints an answer.

use super::*;

const ANSWER: &str = r#"{"ok":true,"result":{
  "level":"elevated","score":84,"history":{"changes":596,"shallow_clone":false},
  "size":{"files_changed":3,"production_lines_added":40,"test_lines_added":20,"other_lines_added":5},
  "reasons":{"rows":[{"code":"widely_called","detail":"changes a::b, called from 60 functions","path":"src/a.rs","line":162}],"total":7},
  "rules_matched":[{"name":"stored format version","level":"high","sites":{"rows":[],"total":1}}],
  "tests_to_run":{"rows":[{"name":"a::tests::one","path":"src/a.rs","line":9}],"total":1},
  "usually_changed_together":[{"path":"README.md","changed_path":"src/a.rs","of":7,"together":6}],
  "unknowns":[]}}"#;

#[test]
fn the_answer_keeps_what_a_reviewer_needs() {
    let found = read(ANSWER.as_bytes()).unwrap();
    assert_eq!(found.level, "elevated");
    assert_eq!((found.score, found.past), (Some(84), Some(596)));
    assert_eq!(
        (found.files, found.production, found.tests, found.other),
        (3, 40, 20, 5)
    );
    // The rule of the repository comes first, and counts.
    assert_eq!(
        found.reasons.rows[0].what,
        "matches the rule stored format version"
    );
    assert_eq!(found.reasons.rows[1].at.as_deref(), Some("src/a.rs:162"));
    assert_eq!(found.reasons.total, 8);
    assert_eq!(found.run.rows[0].what, "a::tests::one");
    assert_eq!(found.missing.rows[0].what, "README.md");
    assert_eq!(found.missing.total, 1);
    assert_eq!(found.unknowns, Rows::default());
}

#[test]
fn a_long_list_is_cut_and_keeps_its_count() {
    let list: Vec<Value> = (0..40)
        .map(|n| serde_json::json!({"name": format!("t{n}")}))
        .collect();
    let cut = rows(&Value::Array(list), &["name"]);
    assert_eq!((cut.rows.len(), cut.total), (MAX_ROWS, 40));
}

#[test]
fn a_refusal_and_a_broken_answer_say_why() {
    let refused = br#"{"ok":false,"error":{"code":"no_merge_base","message":"no common commit"}}"#;
    assert_eq!(read(refused).unwrap_err(), "eg refused: no common commit");
    assert_eq!(read(b"").unwrap_err(), "eg gave no JSON answer");
    assert!(read(b"{}").unwrap_err().contains("no level"));
}

#[test]
fn the_free_memory_reads_from_meminfo() {
    let text = "MemTotal: 8000000 kB\nMemFree: 1 kB\nMemAvailable:  2048000 kB\n";
    assert_eq!(available_kib(text), Some(2_048_000));
    assert_eq!(available_kib("MemTotal: 1 kB\n"), None);
}

#[tokio::test]
async fn no_eg_is_a_reason_and_not_an_error() {
    let risk = measure(None, Path::new("/none"), "a", "b").await;
    assert!(matches!(risk, Risk::Unmeasured(why) if why.contains("not installed")));
    let risk = measure(Some(Path::new("/none/eg")), Path::new("/none"), "a", "b").await;
    assert!(matches!(risk, Risk::Unmeasured(_)));
}

/// A stand-in for `eg` that runs `script`.
#[cfg(unix)]
fn stand_in(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("eg");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[tokio::test]
async fn eg_gets_the_range_the_objects_and_no_key() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("answer"), ANSWER).unwrap();
    let eg = stand_in(
        temp.path(),
        &format!(
            "echo \"$*\" > {0}/args; cat .git/HEAD .git/objects/info/alternates > {0}/borrowed; env > {0}/env; pwd > {0}/pwd; \
             cat {0}/answer",
            temp.path().display()
        ),
    );
    let risk = measure(Some(&eg), Path::new("/projects/.git/app"), "f0", "h1").await;
    assert!(matches!(risk, Risk::Measured(_)), "{risk:?}");
    let seen = |name: &str| std::fs::read_to_string(temp.path().join(name)).unwrap();
    assert_eq!(seen("args").trim(), "risk --range f0..h1 --format json");
    assert_eq!(seen("borrowed"), "h1\n/projects/.git/app/objects\n");
    for line in seen("env").lines() {
        let name = line.split('=').next().unwrap();
        assert!(
            [
                "PATH",
                "HOME",
                "LC_ALL",
                "GIT_CONFIG_NOSYSTEM",
                "GIT_CONFIG_GLOBAL",
                "PWD",
                "OLDPWD",
                "SHLVL",
                "_"
            ]
            .contains(&name),
            "eg got {line}"
        );
    }
    // The folder of the run is gone.
    assert!(!Path::new(seen("pwd").trim()).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_slow_eg_and_a_hungry_eg_end_with_a_reason() {
    let temp = tempfile::tempdir().unwrap();
    let eg = stand_in(temp.path(), "exec sleep 30");
    let at = Path::new("/none");
    let slow = run(&eg, at, "a", "b", Duration::from_millis(200), 0).await;
    assert!(slow.unwrap_err().contains("took longer"));
    if Path::new("/proc/meminfo").is_file() {
        let hungry = run(&eg, at, "a", "b", Duration::from_secs(20), u64::MAX).await;
        assert!(hungry.unwrap_err().contains("more memory"));
    }
}
