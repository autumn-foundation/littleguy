//! What a tool call does, read from its text alone (ADR
//! `a-code-search-asks-the-index`).
//!
//! A shell script can do anything, so the name `run_code` says little. This
//! module reads a script and lists its [`Move`]s, the acts that a reflex can
//! answer. It knows no source of answers, such as the index: a reflex picks
//! the moves that it answers.
//!
//! The one move today is a search of files with `grep`, `rg` or `git grep`.
//! A `grep` that filters the output of another command searches no file, so
//! it is no move.
//!
//! The reader is not a shell. It follows quotes, comments, pipes,
//! redirections and here-documents, and expands nothing. A script that it
//! reads wrong costs a missed move or a useless question, and never changes
//! what the script does.

mod shell;
mod symbol;

use shell::Command;

/// One act of a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Move {
    /// It searches files for a pattern.
    Searches(Search),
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

/// The moves of a shell script, in its order.
#[must_use]
pub fn of_script(script: &str) -> Vec<Move> {
    shell::commands(script)
        .iter()
        .filter_map(search)
        .map(Move::Searches)
        .collect()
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
