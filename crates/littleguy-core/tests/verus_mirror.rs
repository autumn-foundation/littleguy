//! Each Verus proof mirrors a Rust function. This guard fails when a
//! mirrored body drifts from its source, so a proof never covers stale code.
//!
//! A file marks each mirrored body with `// mirror-begin <name>` and
//! `// mirror-end <name>`. A file with one body may leave out the name.
//!
//! The guard finds each pair itself. A proof names its Rust file in its
//! `// mirror: <path> <name>` lines, which `cargo xtask mirror` also reads.
//! So a new proof needs no edit of this file. A hand list of pairs here was
//! in 26 of 127 conflicted merges, and it missed 7 of 72 proofs.

use std::error::Error;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// The marker that opens a mirrored body.
const BEGIN: &str = "// mirror-begin";

/// The marker that closes a mirrored body.
const END: &str = "// mirror-end";

/// The line prefix by which a proof names its Rust file.
const NAMES: &str = "// mirror:";

/// Each mirrored body of `text`, in order, with white space removed.
fn mirrored_bodies(text: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let mut bodies = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(BEGIN) {
        let after = &rest[start..];
        let end = after.find(END).ok_or("a mirror-begin has no mirror-end")?;
        let body: String = after[..end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        bodies.push(body);
        rest = &after[end + END.len()..];
    }
    Ok(bodies)
}

/// Whether a line of `text` opens a mirrored body.
///
/// Only a line that starts with the marker counts. A doc comment that
/// quotes the marker is not a body.
fn has_marker(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start().starts_with(BEGIN))
}

/// The Rust files that the `// mirror:` lines of `text` name, each once.
fn named_sources(text: &str) -> Vec<&str> {
    let mut sources: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix(NAMES))
        .filter_map(|rest| rest.split_whitespace().next())
        .collect();
    sources.sort_unstable();
    sources.dedup();
    sources
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `.rs` file under `dir`, in path order.
fn rust_files(dir: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(next) = dirs.pop() {
        for entry in std::fs::read_dir(&next)? {
            let path = entry?.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The path of `path` from the repository root, with `/` between parts.
fn shown(path: &Path) -> String {
    let root = root();
    let relative = path.strip_prefix(&root).unwrap_or(path);
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Each proof under `formal/verus/src` with a mirrored body, paired with the
/// Rust file that its `// mirror:` lines name.
///
/// A proof with a body but no `// mirror:` line, or with lines that name two
/// files, is a problem. A proof of two files would compare against neither.
fn pairs(problems: &mut Vec<String>) -> Result<Vec<(String, PathBuf)>, Box<dyn Error>> {
    let mut found = Vec::new();
    for proof in rust_files(&root().join("formal/verus/src"))? {
        let text = std::fs::read_to_string(&proof)?;
        if !has_marker(&text) {
            continue;
        }
        match named_sources(&text).as_slice() {
            [source] => found.push(((*source).to_owned(), proof)),
            [] => problems.push(format!("{} names no file in a {NAMES} line", shown(&proof))),
            many => problems.push(format!(
                "{} names more than one file: {many:?}",
                shown(&proof)
            )),
        }
    }
    Ok(found)
}

/// Fails unless each proof mirrors the same bodies, in the same order, as
/// the Rust file that it names. The Rust file may hold no other body, so a
/// kernel never ships a marked body that no proof covers.
#[test]
fn every_proof_matches_the_source_that_it_names() -> TestResult {
    let mut problems = Vec::new();
    let pairs = pairs(&mut problems)?;
    assert!(
        !pairs.is_empty(),
        "no proof under formal/verus/src holds a mirror body: the markers are gone"
    );
    for (source, proof) in &pairs {
        let Ok(source_text) = std::fs::read_to_string(root().join(source)) else {
            problems.push(format!("{} names {source}, which is missing", shown(proof)));
            continue;
        };
        let proof_bodies = mirrored_bodies(&std::fs::read_to_string(proof)?)?;
        if mirrored_bodies(&source_text)? != proof_bodies {
            problems.push(format!(
                "update {} with the new bodies of {source}",
                shown(proof)
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    Ok(())
}

/// Fails when a Rust file under `crates` marks a body that no proof names.
/// Such a body looks proved and is not.
#[test]
fn every_marked_source_has_a_proof() -> TestResult {
    let mut problems = Vec::new();
    let named: Vec<String> = pairs(&mut problems)?
        .into_iter()
        .map(|(source, _)| source)
        .collect();
    for path in rust_files(&root().join("crates"))? {
        let source = shown(&path);
        if has_marker(&std::fs::read_to_string(&path)?) && !named.contains(&source) {
            problems.push(format!("{source} marks a mirror body that no proof names"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    Ok(())
}

/// Fails when the proof of the plan spend holds another hint room than the
/// shipped one. The constant sits outside the mirrored bodies, so the body
/// check cannot see it.
#[test]
fn the_plan_spend_proof_has_the_shipped_hint_room() -> TestResult {
    let proof = std::fs::read_to_string(root().join("formal/verus/src/op_plan.rs"))?;
    let line = format!(
        "pub const SAVE_HINT_ROOM: u64 = {};",
        littleguy_core::op_plan::SAVE_HINT_ROOM
    );
    assert!(proof.contains(&line), "update SAVE_HINT_ROOM in the proof");
    Ok(())
}

#[test]
fn a_body_ignores_white_space_and_keeps_its_order() -> TestResult {
    let text =
        "a\n// mirror-begin f\nx  +  y\n// mirror-end f\n// mirror-begin g\nz\n// mirror-end g\n";
    assert_eq!(
        mirrored_bodies(text)?,
        vec![
            "//mirror-beginfx+y".to_owned(),
            "//mirror-begingz".to_owned()
        ]
    );
    Ok(())
}

#[test]
fn a_body_with_no_end_is_an_error() {
    assert!(mirrored_bodies("// mirror-begin f\nx\n").is_err());
}

#[test]
fn a_quoted_marker_is_not_a_body() {
    assert!(!has_marker(
        "//! Mark a body with `// mirror-begin <name>`.\n"
    ));
    assert!(has_marker("    // mirror-begin f\n"));
}

#[test]
fn the_names_of_a_proof_are_its_distinct_files() {
    let text = "// mirror: a.rs f\n// mirror: a.rs g\n";
    assert_eq!(named_sources(text), vec!["a.rs"]);
    assert_eq!(
        named_sources("// mirror: a.rs f\n// mirror: b.rs g\n"),
        vec!["a.rs", "b.rs"]
    );
}
