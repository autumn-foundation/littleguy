//! The generated `## Script <name>` sections of skills (ADR
//! `skills-consolidate-before-accept`, step 3b).
//!
//! A skill names a script with a marker line, `<!-- lg:script <name> -->`.
//! littleguy writes the section after it, up to `<!-- /lg:script <name> -->`:
//! the runtime, the digest, the argument table, the exit codes, and a
//! warning for each exit code that runs returned and the usage does not
//! name. So a doc cannot drift from the interface that `run_script`
//! enforces. A draft that edits a section by hand is refused, and each
//! accept of a script revision writes the sections again.

use std::fmt::Write as _;
use std::path::Path;

use littleguy_core::script_usage::{self, Usage};
use littleguy_stores::SqliteStores;

/// What a section says of one accepted script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doc {
    /// The interpreter.
    pub runtime: String,
    /// The SHA-256 of the accepted code.
    pub sha256: String,
    /// The declared usage, when the script has one.
    pub usage: Option<Usage>,
    /// The exit codes that runs returned since the accept and the usage
    /// does not name.
    pub unnamed: Vec<i32>,
}

/// The opening marker of the section of `name`.
fn open(name: &str) -> String {
    format!("<!-- lg:script {name} -->")
}

/// The closing marker of the section of `name`.
fn close(name: &str) -> String {
    format!("<!-- /lg:script {name} -->")
}

/// The script name of an opening marker line, if the line is one.
fn opened(line: &str) -> Option<&str> {
    let name = line
        .trim()
        .strip_prefix("<!-- lg:script ")?
        .strip_suffix("-->")?
        .trim();
    (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
}

/// One marked section of a text: the line of its opening marker, the
/// line of its closing marker when it has one, and the script name.
struct Block<'a> {
    name: &'a str,
    start: usize,
    end: Option<usize>,
}

/// The marked sections of `lines`, in order. A closing marker belongs to
/// the nearest opening marker of its name before it, with no other
/// opening marker between them.
fn blocks<'a>(lines: &[&'a str]) -> Vec<Block<'a>> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let Some(name) = opened(lines[at]) else {
            at += 1;
            continue;
        };
        let closing = close(name);
        let end = lines[at + 1..]
            .iter()
            .take_while(|line| opened(line).is_none())
            .position(|line| line.trim() == closing)
            .map(|offset| at + 1 + offset);
        found.push(Block {
            name,
            start: at,
            end,
        });
        at = end.map_or(at + 1, |end| end + 1);
    }
    found
}

/// The script names that `text` marks, in order, each once.
#[must_use]
pub fn named(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut names: Vec<String> = Vec::new();
    for block in blocks(&lines) {
        if !names.iter().any(|name| name == block.name) {
            names.push(block.name.to_owned());
        }
    }
    names
}

/// A cell of a markdown table: a `|` would end the cell.
fn cell(text: &str) -> String {
    text.trim().replace('|', "\\|").replace('\n', " ")
}

/// The section of the script `name`, without its markers.
#[must_use]
pub fn section(name: &str, doc: Option<&Doc>) -> String {
    let mut text = format!("## Script {name}\n\n");
    let Some(doc) = doc else {
        text.push_str("No accepted script has this name, so `run_script` refuses it.");
        return text;
    };
    let short: String = doc.sha256.chars().take(12).collect();
    // A write to a `String` cannot fail.
    let _ = writeln!(
        text,
        "Run it with `run_script`. Runtime `{}`, sha256 `{short}`.",
        cell(&doc.runtime)
    );
    let Some(usage) = &doc.usage else {
        text.push_str("\nNo declared usage: `run_script` checks no argument.");
        return text;
    };
    let _ = writeln!(text, "\nUsage: `{}`", script_usage::line(usage));
    if !usage.args.is_empty() {
        text.push_str("\n| Argument | Required | Pattern |\n| --- | --- | --- |\n");
        for arg in &usage.args {
            let required = if arg.required { "yes" } else { "no" };
            let _ = writeln!(
                text,
                "| {} | {required} | `{}` |",
                cell(&arg.name),
                cell(&arg.pattern)
            );
        }
    }
    if !usage.exits.is_empty() {
        text.push_str("\n| Exit code | Meaning |\n| --- | --- |\n");
        for exit in &usage.exits {
            let _ = writeln!(text, "| {} | {} |", exit.code, cell(&exit.meaning));
        }
    }
    for code in &doc.unnamed {
        let _ = writeln!(
            text,
            "\nWarning: runs returned exit code {code}, which the usage does not name."
        );
    }
    text.trim_end().to_owned()
}

/// `text` with the section of each marked script written by `doc_of`.
/// A marker with no closing marker gets one. Text outside the sections
/// stays as it is.
#[must_use]
pub fn fill(text: &str, doc_of: &dyn Fn(&str) -> Option<Doc>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut at = 0;
    for block in blocks(&lines) {
        out.extend(lines[at..block.start].iter().map(|line| (*line).to_owned()));
        out.push(open(block.name));
        out.push(section(block.name, doc_of(block.name).as_ref()));
        out.push(close(block.name));
        at = block.end.map_or(block.start + 1, |end| end + 1);
    }
    out.extend(lines[at..].iter().map(|line| (*line).to_owned()));
    let mut filled = out.join("\n");
    if text.ends_with('\n') {
        filled.push('\n');
    }
    filled
}

/// The first script whose closed section in `text` differs from the one
/// that `doc_of` writes, if any: a hand edit, which is refused. An empty
/// section asks for the section, as an open marker alone does.
#[must_use]
pub fn hand_edit(text: &str, doc_of: &dyn Fn(&str) -> Option<Doc>) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    blocks(&lines).into_iter().find_map(|block| {
        let end = block.end?;
        let written = lines[block.start + 1..end].join("\n");
        if written.trim().is_empty() {
            return None;
        }
        let expected = section(block.name, doc_of(block.name).as_ref());
        (written.trim() != expected.trim()).then(|| block.name.to_owned())
    })
}

/// What the section of the accepted script `name` says now.
#[must_use]
pub fn doc_of(stores: &SqliteStores, name: &str) -> Option<Doc> {
    let script = stores.script(name).ok().flatten()?;
    let usage = crate::scripts::usage_of(&script.usage).ok().flatten();
    let unnamed = usage
        .as_ref()
        .map(|usage| {
            stores
                .script_exit_codes(&script.name, script.accepted_ms)
                .unwrap_or_default()
                .into_iter()
                .filter(|code| !script_usage::names_exit(usage, *code))
                .collect()
        })
        .unwrap_or_default();
    Some(Doc {
        runtime: script.runtime,
        sha256: script.sha256,
        usage,
        unnamed,
    })
}

/// Why `body` of a skill draft is refused: a section that it edits by
/// hand. `None` when the sections are as littleguy writes them.
#[must_use]
pub fn refusal(stores: &SqliteStores, body: &str) -> Option<String> {
    hand_edit(body, &|name| doc_of(stores, name)).map(|name| {
        format!(
            "littleguy writes the section between `<!-- lg:script {name} -->` and \
             `<!-- /lg:script {name} -->` from the accepted script, so it cannot drift from what \
             run_script enforces. Keep the marker lines and leave the lines between them out, or \
             as littleguy wrote them"
        )
    })
}

/// Writes the sections of the script `name` again in each skill of `dir`
/// that marks it. A file whose text does not change is not written. A
/// filled file that would not load, such as one over the body limit of
/// the engine, is not written either: the skill keeps its old sections
/// and stays loaded, and the log says why. Returns the names of the
/// skills that changed.
///
/// # Errors
///
/// Returns an error when the folder or a file cannot be read or written.
pub fn refresh(dir: &Path, stores: &SqliteStores, name: &str) -> anyhow::Result<Vec<String>> {
    #[cfg(feature = "aletheia")]
    let _guard = crate::mirror::lock_shelf();
    let mut changed = Vec::new();
    for skill in crate::skills::load(dir)?.skills {
        if !named(&skill.body).iter().any(|marked| marked == name) {
            continue;
        }
        let text = std::fs::read_to_string(&skill.path)?;
        let filled = fill(&text, &|marked| doc_of(stores, marked));
        if filled == text {
            continue;
        }
        let installed = match crate::skills::parse(&filled, &skill.path) {
            Ok(installed) => installed,
            Err(reason) => {
                tracing::warn!(skill = %skill.name, script = %name, "the script section was not written: {reason}");
                continue;
            }
        };
        std::fs::write(&installed.path, filled)?;
        #[cfg(feature = "aletheia")]
        if let Err(error) = stores.record_skill_changes(
            &[(skill.name.clone(), crate::mirror::skill_text(&skill))].into(),
            &[(
                installed.name.clone(),
                crate::mirror::skill_text(&installed),
            )]
            .into(),
        ) {
            tracing::warn!(%error, "skill history missed a script section update");
        }
        changed.push(skill.name);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests;
