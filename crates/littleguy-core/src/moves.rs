//! What a tool call does, read from its text alone (ADR
//! `a-reflex-answers-a-move`).
//!
//! A shell script can do anything, so the name `run_code` says little. This
//! module reads a call and lists its [`Move`]s, the acts that a reflex can
//! answer: a search, a read, an edit, a command. It knows no source of
//! answers, such as an index: a reflex picks the moves that it answers.
//!
//! A search is `grep_files`, or `grep`, `rg` or `git grep` in a script. A
//! `grep` that filters the output of another command searches no file, so
//! it is only a command.
//!
//! The reader is not a shell. It follows quotes, comments, pipes,
//! redirections and here-documents, and expands nothing. A script that it
//! reads wrong costs a missed move or a useless question, and never changes
//! what the script does.

mod shell;
mod symbol;

use serde_json::Value;
use shell::Command;

/// One act of a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Move {
    /// It searches files for a pattern.
    Searches(Search),
    /// It reads this file or folder.
    Reads(String),
    /// It changes this file.
    Edits(String),
    /// It runs this command: its words, with one space between them.
    Runs(String),
    /// It calls this tool.
    Calls(String),
}

/// The tools that take a shell script in `code`.
const SCRIPT_TOOLS: [&str; 2] = ["run_code", "start_job"];

/// The moves of a call of `tool` with `input`, in its order. Each call is
/// at least the move [`Move::Calls`].
#[must_use]
pub fn of_call(tool: &str, input: &Value) -> Vec<Move> {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let mut moves = vec![Move::Calls(tool.to_owned())];
    match tool {
        "grep_files" => moves.extend(text("pattern").map(|pattern| {
            Move::Searches(Search {
                patterns: vec![pattern.to_owned()],
                paths: text("path").map(str::to_owned).into_iter().collect(),
            })
        })),
        "read_file" | "project_read" | "editor_read" => {
            moves.extend(text("path").map(|path| Move::Reads(path.to_owned())));
        }
        "write_file" | "delete_file" => {
            moves.extend(text("path").map(|path| Move::Edits(path.to_owned())));
        }
        "project_edit" | "editor_edit" => {
            let edits = input.get("edits").and_then(Value::as_array);
            for path in edits.into_iter().flatten().filter_map(|edit| {
                let path = edit.get("path")?.as_str()?;
                Some(Move::Edits(path.to_owned()))
            }) {
                if !moves.contains(&path) {
                    moves.push(path);
                }
            }
        }
        // The editor runs one program with its arguments, and no shell.
        "editor_run" => {
            let args = input.get("args").and_then(Value::as_array);
            let args = args.into_iter().flatten().filter_map(Value::as_str);
            if let Some(program) = text("command") {
                let words = std::iter::once(program).chain(args);
                moves.extend(of_command(&Command {
                    words: words.map(str::to_owned).collect(),
                    piped: false,
                }));
            }
        }
        _ if SCRIPT_TOOLS.contains(&tool) && matches!(text("runtime"), Some("bash" | "sh")) => {
            moves.extend(text("code").map(of_script).unwrap_or_default());
        }
        _ => {}
    }
    moves
}

/// How a script ended, read from the result of its call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Whether it failed: an exit code that is not zero, a signal or a
    /// timeout. A script such as `cargo test | tail` hides a failure.
    pub failed: bool,
    /// What it printed: `stdout`, then `stderr`. The editor gives both in
    /// one `output`.
    pub output: String,
}

/// The outcome in `result`, or `None` when it is not the result of a
/// script. The local sandbox gives a `status`, and a run on another
/// host gives an `exit_code`.
#[must_use]
pub fn outcome(result: &Value) -> Option<Outcome> {
    let failed = if let Some(code) = result.get("exit_code") {
        code.as_i64() != Some(0) || result["timed_out"] == true
    } else {
        let status = result.get("status")?;
        let kind = status.get("kind")?.as_str()?;
        kind != "exited" || status["code"].as_i64() != Some(0)
    };
    let stream = |key: &str| result[key].as_str().unwrap_or_default();
    let mut output = stream("stdout").to_owned();
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(stream("stderr"));
    output.push_str(stream("output"));
    Some(Outcome { failed, output })
}

/// A search of files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    /// The patterns, as the script gives them.
    pub patterns: Vec<String>,
    /// The files and folders. An empty list is the current folder.
    pub paths: Vec<String>,
}

/// The folders that hold no code of a project.
const OTHER_FOLDERS: [&str; 6] = ["/tmp/", "/var/", "/proc/", "/etc/", "/dev/", "target/"];

/// The ends of files that hold no code.
const OTHER_FILES: [&str; 7] = [".log", ".lock", ".txt", ".md", ".json", ".jsonl", ".csv"];

impl Search {
    /// Whether the search can reach code: some path is not a log, a text
    /// file or a folder outside each project.
    #[must_use]
    pub fn in_code(&self) -> bool {
        self.paths.is_empty()
            || self.paths.iter().any(|path| {
                let path = path.strip_prefix("./").unwrap_or(path);
                !(OTHER_FOLDERS.iter().any(|folder| path.starts_with(folder))
                    || OTHER_FILES.iter().any(|end| path.ends_with(end)))
            })
    }

    /// The names of code that the patterns look for, each one once. Text
    /// that only might be a name, such as one plain word, is none.
    #[must_use]
    pub fn symbols(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for name in self
            .patterns
            .iter()
            .flat_map(|text| symbol::in_pattern(text))
        {
            if !found.contains(&name) {
                found.push(name);
            }
        }
        found
    }
}

/// The moves of a shell script, in its order. Each command is a
/// [`Move::Runs`], and a command that searches files is a
/// [`Move::Searches`] too.
#[must_use]
pub fn of_script(script: &str) -> Vec<Move> {
    shell::commands(script)
        .iter()
        .flat_map(of_command)
        .collect()
}

/// The moves of one command.
fn of_command(command: &Command) -> impl Iterator<Item = Move> + use<> {
    let runs = Move::Runs(command.words.join(" "));
    std::iter::once(runs).chain(search(command).map(Move::Searches))
}

/// The search that `command` runs, if any.
fn search(command: &Command) -> Option<Search> {
    let Command { words, piped } = command;
    let (tool, arguments) = words.split_first()?;
    let tool = tool.rsplit('/').next()?;
    // `git grep` reads the files of the repository, never a pipe.
    let (ripgrep, git, arguments) = match tool {
        "rg" => (true, false, arguments),
        "grep" | "egrep" | "fgrep" => (false, false, arguments),
        "git" => (false, true, git_grep(arguments)?),
        // Each file that `find` finds goes to the command after `-exec`.
        "find" => {
            let at = arguments
                .iter()
                .position(|word| word.starts_with("-exec"))?;
            let words = arguments.get(at + 1..)?.to_vec();
            return search(&Command {
                words,
                piped: false,
            });
        }
        _ => return None,
    };
    let read = Arguments::read(arguments, ripgrep)?;
    let own_files = git || (ripgrep && !piped) || read.recursive;
    (own_files || !read.search.paths.is_empty()).then_some(read.search)
}

/// The arguments of the `grep` in the arguments of `git`.
fn git_grep(mut words: &[String]) -> Option<&[String]> {
    loop {
        let (word, rest) = words.split_first()?;
        match word.as_str() {
            "grep" => return Some(rest),
            "-C" | "-c" => words = rest.get(1..)?,
            flag if flag.starts_with('-') => words = rest,
            _ => return None,
        }
    }
}

/// The long flags of `grep` and `rg` that take the next word.
const LONG_VALUES: [&str; 17] = [
    "--after-context",
    "--before-context",
    "--context",
    "--max-count",
    "--glob",
    "--iglob",
    "--type",
    "--type-not",
    "--include",
    "--exclude",
    "--exclude-dir",
    "--max-depth",
    "--threads",
    "--replace",
    "--sort",
    "--max-columns",
    "--colors",
];

/// The arguments of a `grep` or an `rg`.
#[derive(Default)]
struct Arguments {
    search: Search,
    recursive: bool,
}

impl Arguments {
    /// Reads `words`. `None` when they search no pattern that the text
    /// shows: an inverted search, a list of files, or a pattern in a file.
    fn read(words: &[String], ripgrep: bool) -> Option<Self> {
        let mut read = Self::default();
        let mut plain: Vec<String> = Vec::new();
        let mut words = words.iter();
        while let Some(word) = words.next() {
            if word == "--" {
                plain.extend(words.by_ref().cloned());
            } else if let Some(long) = word.strip_prefix("--") {
                match long.split_once('=') {
                    Some(("regexp", pattern)) => read.search.patterns.push(pattern.to_owned()),
                    Some(("file", _)) => return None,
                    Some(_) => {}
                    None => match long {
                        "regexp" => read.search.patterns.push(words.next()?.clone()),
                        "file" | "files" | "invert-match" | "version" | "help" => return None,
                        "recursive" => read.recursive = true,
                        _ if LONG_VALUES.contains(&word.as_str()) => {
                            words.next();
                        }
                        _ => {}
                    },
                }
            } else if word.len() > 1 && word.starts_with('-') {
                read.short(&word[1..], ripgrep, &mut words)?;
            } else {
                plain.push(word.clone());
            }
        }
        if read.search.patterns.is_empty() {
            if plain.is_empty() {
                return None;
            }
            read.search.patterns.push(plain.remove(0));
        }
        // A `-` is the pipe, not a file.
        plain.retain(|path| path != "-");
        read.search.paths = plain;
        Some(read)
    }

    /// Reads a group of short flags, such as `rnA3`.
    fn short<'a>(
        &mut self,
        flags: &str,
        ripgrep: bool,
        rest: &mut impl Iterator<Item = &'a String>,
    ) -> Option<()> {
        let values = if ripgrep { "ABCmgtTjMdEr" } else { "ABCmdD" };
        for (at, flag) in flags.char_indices() {
            let after = &flags[at + flag.len_utf8()..];
            match flag {
                'e' => {
                    let pattern = if after.is_empty() {
                        rest.next()?.clone()
                    } else {
                        after.to_owned()
                    };
                    self.search.patterns.push(pattern);
                    return Some(());
                }
                'f' | 'v' | 'V' => return None,
                _ if values.contains(flag) => {
                    if after.is_empty() {
                        rest.next();
                    }
                    return Some(());
                }
                'r' | 'R' => self.recursive = true,
                _ => {}
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests;
