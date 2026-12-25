//! Instruction counts of `grep_files` and `search_notes` over a workspace
//! of source code, under callgrind (ADR `profile-under-valgrind`).
//!
//! Each bench calls the tool as the agent loop does, on a workspace that
//! the setup builds. A search of code mostly reads lines that do not
//! match, so the names it looks for are rare. Run them with
//! `cargo xtask profile bench workspace`.
#![expect(
    missing_docs,
    reason = "the gungraun macros generate undocumented modules"
)]
#![cfg_attr(
    target_os = "linux",
    expect(
        clippy::significant_drop_tightening,
        reason = "the gungraun macros on Linux hold a profiling lock to the end"
    )
)]

use std::fmt::Write as _;
use std::hint::black_box;

use autumn_harvest_agent::{RunId, ToolContext, Workspace, WorkspaceHandle};
use gungraun::prelude::*;
use littleguy_tools::{DEFAULT_GREP_MATCHES, grep_files_tool, search_notes_tool};
use serde_json::{Value, json};
use tokio::runtime::{Builder, Runtime};

/// A source file of `parts` functions, 14 lines each. Its lines have the
/// lengths of the code in this repository, some 35 bytes on average. One
/// file in 25 starts a turn.
fn source(file: usize, parts: usize) -> String {
    let mut text = format!("//! Module {file} of the assistant.\n\nuse std::sync::Arc;\n\n");
    if file.is_multiple_of(25) {
        text.push_str("pub fn begin_turn(id: TurnId) -> Turn {\n    Turn::open(id)\n}\n\n");
    }
    for part in 0..parts {
        let _ = write!(
            text,
            "/// Reads row {part} of the store, or `None` when it is gone.\n\
             ///\n\
             /// # Errors\n\
             ///\n\
             /// Returns an error when the database fails.\n\
             pub fn row_{part}(store: &Store, key: &str) -> Result<Option<Row>> {{\n\
             \x20   let found = store.rows()?.into_iter().find(|row| row.key == key);\n\
             \x20   if found.is_none() {{\n\
             \x20       tracing::debug!(key, \"the store has no such row\");\n\
             \x20       return Ok(None);\n\
             \x20   }}\n\
             \x20   Ok(found)\n\
             }}\n\n"
        );
    }
    text
}

/// A runtime, and the context of a call on a workspace.
type Call = (Runtime, ToolContext);

/// The call on a workspace of `files` source files of 25 functions each,
/// some 11 KB a file, or `None` when the setup fails.
fn call(files: usize) -> Option<Call> {
    let handle = WorkspaceHandle::new(Workspace::default());
    handle
        .with(|workspace| {
            (0..files).try_for_each(|file| {
                workspace.write(&format!("src/part_{file:04}.rs"), source(file, 25))
            })
        })
        .ok()?;
    let mut ctx = ToolContext::new(RunId::new("bench"), "call-1");
    ctx.workspace = Some(handle);
    Some((Builder::new_current_thread().build().ok()?, ctx))
}

/// What `grep_files` answers to `pattern`. The bench of a failed setup
/// gives `None`, and its count falls to almost nothing.
fn grep(call: Option<Call>, pattern: &str, limit: usize) -> Option<Value> {
    let (runtime, ctx) = call?;
    let input = json!({"pattern": black_box(pattern), "limit": limit});
    black_box(
        runtime
            .block_on(grep_files_tool().execute(input, &ctx))
            .ok(),
    )
}

// Where a function is defined: two literals in a few files.
#[library_benchmark]
#[bench::files_15(args = (15), setup = call)]
#[bench::files_150(args = (150), setup = call)]
#[bench::files_600(args = (600), setup = call)]
fn definition(input: Option<Call>) -> Option<Value> {
    grep(input, "fn (begin|end)_turn", DEFAULT_GREP_MATCHES)
}

// A pattern that starts at the start of a line and holds a class.
#[library_benchmark]
#[bench::files_150(args = (150), setup = call)]
fn anchored(input: Option<Call>) -> Option<Value> {
    grep(input, r"^pub fn \w+_turn\(", DEFAULT_GREP_MATCHES)
}

// A word that each file holds many times, so the first file fills the
// limit.
#[library_benchmark]
#[bench::files_150(args = (150), setup = call)]
fn common(input: Option<Call>) -> Option<Value> {
    grep(input, "store", DEFAULT_GREP_MATCHES)
}

// Each match of a word that every block of text holds: the worst case of a
// search that skips the text without a match.
#[library_benchmark]
#[bench::files_150(args = (150), setup = call)]
fn dense(input: Option<Call>) -> Option<Value> {
    grep(input, "store", 100_000)
}

/// The call on a workspace as [`call`] builds it, where one file in 7 holds
/// a character outside ASCII near its middle. That is the share in the
/// code of this repository.
fn noted(files: usize) -> Option<Call> {
    let (runtime, ctx) = call(files)?;
    ctx.workspace
        .as_ref()?
        .with(|workspace| {
            (0..files).step_by(7).try_for_each(|file| {
                let text = format!("{}// Öl für Ægir.\n{}", source(file, 12), source(file, 13));
                workspace.write(&format!("src/part_{file:04}.rs"), text)
            })
        })
        .ok()?;
    Some((runtime, ctx))
}

/// What `search_notes` answers to `query`, as [`grep`] does for a pattern.
fn search(call: Option<Call>, query: &str) -> Option<Value> {
    let (runtime, ctx) = call?;
    let input = json!({"query": black_box(query)});
    black_box(
        runtime
            .block_on(search_notes_tool().execute(input, &ctx))
            .ok(),
    )
}

// Four words, and few files hold one: the usual half memory of a file.
#[library_benchmark]
#[bench::files_15(args = (15), setup = noted)]
#[bench::files_150(args = (150), setup = noted)]
#[bench::files_600(args = (600), setup = noted)]
fn rare_words(input: Option<Call>) -> Option<Value> {
    search(input, "house key ring rotation")
}

// Words that each file holds many times.
#[library_benchmark]
#[bench::files_150(args = (150), setup = noted)]
fn common_words(input: Option<Call>) -> Option<Value> {
    search(input, "store row error")
}

// A word outside ASCII. One file in 7 holds it.
#[library_benchmark]
#[bench::files_150(args = (150), setup = noted)]
fn other_letters(input: Option<Call>) -> Option<Value> {
    search(input, "ægir")
}

library_benchmark_group!(
    name = workspace,
    benchmarks = [
        definition,
        anchored,
        common,
        dense,
        rare_words,
        common_words,
        other_letters
    ]
);

main!(library_benchmark_groups = workspace);
