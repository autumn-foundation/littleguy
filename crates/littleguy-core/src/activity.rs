//! What a tool call does, as one short line for the owner (ADR
//! `the-chat-says-what-it-does`).
//!
//! The chat shows the line while the call runs: `Running cargo test`, not
//! `run_code {"runtime": "sh", "code": "cargo test"}`. A tool that this
//! list does not know, such as a tool of an MCP server, shows its name.
//!
//! The arguments come from the model. So the line is one line, it is short,
//! and a character that does not show has a mark.

use serde_json::Value;

use crate::{call_purpose, code_text};

/// The most characters of the subject, before the marks of [`code_text`].
pub const MAX_SUBJECT_CHARS: usize = 80;

/// The most characters of the name of a tool that this list does not know.
const MAX_NAME_CHARS: usize = 64;

/// The argument keys that name what a call acts on, the best first.
const SUBJECT_KEYS: [&str; 9] = [
    "path", "url", "query", "pattern", "name", "title", "topic", "project", "job",
];

/// Where a call says what it acts on.
#[derive(Debug, Clone, Copy)]
enum Subject {
    /// Nowhere that helps the owner.
    Nowhere,
    /// In this argument.
    Key(&'static str),
    /// In the first line of `code` that does something.
    Code,
    /// In the paths of `edits`.
    Edits,
}

/// The words for a call of `tool`, and where its subject is. `None` for a
/// tool that this list does not know.
fn words(tool: &str) -> Option<(&'static str, Subject)> {
    use Subject::{Code, Edits, Key, Nowhere};
    Some(match tool {
        "read_file" | "project_read" | "editor_read" | "read_note" => {
            let key = if tool == "read_note" { "name" } else { "path" };
            ("Reading", Key(key))
        }
        "write_file" => ("Writing", Key("path")),
        "delete_file" => ("Deleting", Key("path")),
        "list_files" => ("Listing files", Nowhere),
        "grep_files" => ("Searching files for", Key("pattern")),
        "web_fetch" => ("Reading", Key("url")),
        "web_search" => ("Searching the web for", Key("query")),
        "search_notes" => ("Searching notes for", Key("query")),
        "recall" => ("Searching memory for", Key("query")),
        "memory" => ("Updating memory", Nowhere),
        "note" => ("Updating notes", Nowhere),
        "read_main_chat" => ("Reading the main chat", Nowhere),
        "list_plans" => ("Checking plans", Nowhere),
        "save_progress" => ("Saving progress notes", Nowhere),
        "update_plan" => ("Updating its plan", Nowhere),
        "now" => ("Checking the time", Nowhere),
        "run_code" => ("Running", Code),
        "start_job" => ("Starting a job:", Code),
        "job_wait" => ("Waiting for job", Key("job")),
        "job_status" => ("Checking job", Key("job")),
        "job_cancel" => ("Stopping job", Key("job")),
        "run_script" => ("Running the script", Key("name")),
        "load_skill" => ("Loading the skill", Key("name")),
        "discover_tools" => ("Looking for a tool:", Key("query")),
        "discover_skills" => ("Looking for a skill:", Key("query")),
        "project_edit" => ("Editing", Edits),
        "project_status" => ("Checking the changes in", Key("project")),
        "project_sync" => ("Syncing", Key("project")),
        "project_checks" => ("Checking CI of", Key("project")),
        "project_reviews" => ("Reading the reviews of", Key("topic")),
        "answer_reviews" => ("Answering the reviews of", Key("topic")),
        "propose_branch" => ("Pushing the branch", Key("topic")),
        "review_change" => ("Reviewing the change", Key("topic")),
        "open_pr" => ("Opening a pull request:", Key("title")),
        "propose_patch" => ("Proposing a patch:", Key("title")),
        "read_issues" => ("Reading issues of", Key("project")),
        _ => return None,
    })
}

/// What a call of `tool` with `input` does, as one short line.
///
/// A call through an `execute_tool` of a gateway says what the inner tool
/// does.
#[must_use]
pub fn activity(tool: &str, input: &Value) -> String {
    if (tool == "execute_tool" || tool.ends_with("__execute_tool"))
        && let Some(inner) = input.get("name").and_then(Value::as_str)
        && inner != tool
    {
        let nothing = Value::Null;
        return plain(inner, input.get("arguments").unwrap_or(&nothing));
    }
    plain(tool, input)
}

/// What a call of `tool` with `input` does, with no look inside a gateway
/// call.
fn plain(tool: &str, input: &Value) -> String {
    let Some((verb, subject)) = words(tool) else {
        let name = shown(tool, MAX_NAME_CHARS).unwrap_or_else(|| String::from("a tool"));
        let subject = SUBJECT_KEYS.iter().find_map(|key| text(input, key));
        return subject.map_or_else(
            || format!("Using {name}"),
            |subject| format!("Using {name}: {subject}"),
        );
    };
    let subject = match subject {
        Subject::Nowhere => return verb.to_owned(),
        Subject::Key(key) => text(input, key),
        Subject::Code => input
            .get("code")
            .and_then(Value::as_str)
            .and_then(first_step)
            .and_then(|line| shown(line, MAX_SUBJECT_CHARS)),
        Subject::Edits => edits(input),
    };
    subject.map_or_else(|| bare(tool), |subject| format!("{verb} {subject}"))
}

/// The line of a call whose subject is missing.
fn bare(tool: &str) -> String {
    match tool {
        "run_code" => String::from("Running code"),
        "start_job" => String::from("Starting a job"),
        _ => format!("Using {tool}"),
    }
}

/// The text argument `key` of `input` as one short line.
fn text(input: &Value, key: &str) -> Option<String> {
    shown(input.get(key)?.as_str()?, MAX_SUBJECT_CHARS)
}

/// `text` as one line of at most `max` characters, with a mark for each
/// character that does not show. `None` when it holds no word.
fn shown(text: &str, max: usize) -> Option<String> {
    call_purpose::line(text, max).map(|line| code_text::text(&line))
}

/// The first line of `code` that does something. A comment, an import and
/// a shell option say nothing about the work. When each line is one of
/// them, the first line stands for the code.
fn first_step(code: &str) -> Option<&str> {
    const SETUP: [&str; 4] = ["#", "set -", "import ", "from "];
    let mut lines = code.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.clone().next();
    lines
        .find(|line| !SETUP.iter().any(|setup| line.starts_with(setup)))
        .or(first)
}

/// The first path of `edits`, and how many other files the call edits.
fn edits(input: &Value) -> Option<String> {
    let mut paths: Vec<&str> = Vec::new();
    for path in input.get("edits")?.as_array()?.iter().filter_map(|edit| {
        edit.get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.trim().is_empty())
    }) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let first = shown(paths.first()?, MAX_SUBJECT_CHARS)?;
    let more = u64::try_from(paths.len().saturating_sub(1)).unwrap_or(u64::MAX);
    Some(if more == 0 {
        first
    } else {
        format!("{first} and {}", crate::plural::counted(more, "more file"))
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_known_tool_says_what_it_does() {
        for (tool, input, line) in [
            ("note", json!({"name": "private"}), "Updating notes"),
            ("read_main_chat", json!({}), "Reading the main chat"),
            ("list_plans", json!({"goal": 1}), "Checking plans"),
            (
                "read_file",
                json!({"path": "src/main.rs"}),
                "Reading src/main.rs",
            ),
            (
                "web_search",
                json!({"query": "rust 1.95"}),
                "Searching the web for rust 1.95",
            ),
            ("list_files", json!({}), "Listing files"),
            (
                "open_pr",
                json!({"project": "zerg", "topic": "x", "title": "Fix it", "body": "b"}),
                "Opening a pull request: Fix it",
            ),
            ("read_note", json!({"name": "plan.md"}), "Reading plan.md"),
        ] {
            assert_eq!(activity(tool, &input), line);
        }
    }

    #[test]
    fn code_shows_its_first_step_and_not_its_setup() {
        let code = "#!/bin/sh\n\nset -eu\n  cargo test   --workspace\necho done";
        let input = json!({"runtime": "sh", "code": code});
        assert_eq!(
            activity("run_code", &input),
            "Running cargo test --workspace"
        );
        assert_eq!(
            activity("start_job", &input),
            "Starting a job: cargo test --workspace"
        );
        let only_setup = json!({"code": "import os\nimport sys"});
        assert_eq!(activity("run_code", &only_setup), "Running import os");
        assert_eq!(
            activity("run_code", &json!({"code": " \n"})),
            "Running code"
        );
    }

    #[test]
    fn an_edit_names_the_first_file_and_counts_the_others() {
        let input = |paths: &[&str]| {
            let edits: Vec<Value> = paths.iter().map(|path| json!({"path": path})).collect();
            json!({"project": "zerg", "edits": edits})
        };
        let line = |paths: &[&str]| activity("project_edit", &input(paths));
        assert_eq!(line(&["a.rs"]), "Editing a.rs");
        // Two edits of one file are one file.
        assert_eq!(line(&["a.rs", "a.rs"]), "Editing a.rs");
        assert_eq!(line(&["a.rs", "b.rs"]), "Editing a.rs and 1 more file");
        assert_eq!(
            line(&["a.rs", "b.rs", "c.rs"]),
            "Editing a.rs and 2 more files"
        );
        assert_eq!(line(&[]), "Using project_edit");
    }

    #[test]
    fn a_tool_of_a_server_shows_its_name_and_a_gateway_call_its_inner_tool() {
        assert_eq!(
            activity("github__search_issues", &json!({"query": "is:open"})),
            "Using github__search_issues: is:open"
        );
        assert_eq!(
            activity("kicad__drc", &json!({"deep": true})),
            "Using kicad__drc"
        );
        let call = json!({"name": "kicad__drc", "arguments": {"path": "a.kicad_pcb"}});
        for gateway in ["execute_tool", "tools__execute_tool"] {
            assert_eq!(activity(gateway, &call), "Using kicad__drc: a.kicad_pcb");
        }
        assert_eq!(activity("execute_tool", &json!({})), "Using execute_tool");
    }

    #[test]
    fn a_hidden_character_shows_as_a_mark() {
        assert_eq!(
            activity("read_file", &json!({"path": "a\u{202e}b"})),
            "Reading a<U+202E>b"
        );
    }

    proptest! {
        /// No argument breaks the line or makes it long, whatever the tool.
        #[test]
        fn an_activity_is_one_short_line(
            tool in prop_oneof![
                Just(String::from("run_code")),
                Just(String::from("project_edit")),
                Just(String::from("read_file")),
                any::<String>(),
            ],
            text in any::<String>(),
            times in 1usize..50,
        ) {
            let text = text.repeat(times);
            let input = json!({"path": text, "code": text, "edits": [{"path": text}]});
            let line = activity(&tool, &input);
            prop_assert!(!line.is_empty());
            prop_assert!(!line.chars().any(char::is_control));
            // A mark takes at most ten characters.
            prop_assert!(line.chars().count() <= 10 * (MAX_SUBJECT_CHARS + MAX_NAME_CHARS) + 40);
        }
    }
}
