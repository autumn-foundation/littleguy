//! The declared interface of a script (ADR `skills-consolidate-before-accept`).
//!
//! A script draft names each argument with a pattern and whether it is
//! required, and each exit code with its meaning. `run_script` checks each
//! call against it and refuses one that does not match. The docs of a
//! script come from it, so they cannot drift from what `run_script`
//! enforces.
//!
//! Arguments are positional. The required ones come first, and a call
//! gives at least those and at most all. Each argument must match its
//! pattern in whole: the pattern is a regular expression that is anchored
//! at both ends.

use serde::{Deserialize, Serialize};

/// The most arguments that a usage declares.
pub const MAX_ARGS: usize = 16;

/// The most exit codes that a usage declares.
pub const MAX_EXITS: usize = 16;

/// The most characters of a pattern.
pub const MAX_PATTERN_CHARS: usize = 200;

/// The most characters of a name or a meaning.
pub const MAX_TEXT_CHARS: usize = 200;

/// The interface of a script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// The arguments, in argv order.
    #[serde(default)]
    pub args: Vec<Arg>,
    /// The exit codes and what each means.
    #[serde(default)]
    pub exits: Vec<Exit>,
}

/// One positional argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arg {
    /// What it is, such as `repo`.
    pub name: String,
    /// A regular expression that the whole argument matches.
    pub pattern: String,
    /// Whether a call must give it.
    #[serde(default = "yes")]
    pub required: bool,
}

const fn yes() -> bool {
    true
}

/// One exit code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    /// The code, from 0 to 255.
    pub code: u8,
    /// What it means.
    pub meaning: String,
}

/// The whole-match form of `pattern`. The pattern compiles alone first.
/// So its groups balance, and it cannot close the wrapper group and add
/// an alternative outside the anchors, as `a)|(?:b` would.
///
/// A pattern such as `(?x)a#` ends in a comment, and the comment takes in
/// the end of the wrapper (issue 344). Then a line feed ends the comment.
/// Under `(?x)` it matches nothing itself.
fn anchored(pattern: &str) -> Result<regex::Regex, regex::Error> {
    regex::Regex::new(pattern)?;
    regex::Regex::new(&format!("^(?:{pattern})$"))
        .or_else(|_| regex::Regex::new(&format!("^(?:{pattern}\n)$")))
}

/// Why the names of a new draft are refused, or `None` when each one
/// reads as one argument in the usage [`line`] (issue 344).
///
/// It is apart from [`refusal`], because `run_script` applies that one to
/// each accepted script. A script that the owner accepted with such a name
/// still runs.
#[must_use]
pub fn name_refusal(usage: &Usage) -> Option<String> {
    let at = usage.args.iter().position(|arg| {
        let name = arg.name.trim();
        name.contains(['<', '>', '[', ']'])
            || name.chars().any(char::is_control)
            || crate::code_text::hidden(name) > 0
    })?;
    Some(format!(
        "the name of argument {} holds `<`, `>`, `[`, `]`, a line break or a character that does \
         not show. The usage line puts each name in `<>` or `[]`, so use plain words",
        at + 1
    ))
}

/// Why `usage` is refused, or `None` when it is valid.
#[must_use]
pub fn refusal(usage: &Usage) -> Option<String> {
    if usage.args.len() > MAX_ARGS {
        return Some(format!("`usage` declares at most {MAX_ARGS} arguments"));
    }
    if usage.exits.len() > MAX_EXITS {
        return Some(format!("`usage` declares at most {MAX_EXITS} exit codes"));
    }
    let mut optional = false;
    for (at, arg) in usage.args.iter().enumerate() {
        let name = arg.name.trim();
        if name.is_empty() || name.chars().count() > MAX_TEXT_CHARS {
            return Some(format!(
                "argument {} needs a name of 1 to {MAX_TEXT_CHARS} characters",
                at + 1
            ));
        }
        if usage.args[..at]
            .iter()
            .any(|other| other.name.trim() == name)
        {
            return Some(format!("two arguments are named `{name}`"));
        }
        if arg.pattern.is_empty() || arg.pattern.chars().count() > MAX_PATTERN_CHARS {
            return Some(format!(
                "the pattern of `{name}` must have 1 to {MAX_PATTERN_CHARS} characters"
            ));
        }
        if let Err(error) = anchored(&arg.pattern) {
            return Some(format!("the pattern of `{name}` does not compile: {error}"));
        }
        if arg.required && optional {
            return Some(format!(
                "`{name}` is required but follows an optional argument. Put the required ones first"
            ));
        }
        optional |= !arg.required;
    }
    for (at, exit) in usage.exits.iter().enumerate() {
        let meaning = exit.meaning.trim();
        if meaning.is_empty() || meaning.chars().count() > MAX_TEXT_CHARS {
            return Some(format!(
                "exit code {} needs a meaning of 1 to {MAX_TEXT_CHARS} characters",
                exit.code
            ));
        }
        if usage.exits[..at]
            .iter()
            .any(|other| other.code == exit.code)
        {
            return Some(format!("exit code {} is declared twice", exit.code));
        }
    }
    None
}

/// Why `args` do not fit `usage`, or `Ok` when they do.
///
/// # Errors
///
/// Returns the reason for the assistant, with the usage line.
pub fn check(usage: &Usage, args: &[String]) -> Result<(), String> {
    let required = usage.args.iter().filter(|arg| arg.required).count();
    if args.len() < required || args.len() > usage.args.len() {
        return Err(format!(
            "the script takes {} arguments, and the call gave {}. Usage: {}",
            if required == usage.args.len() {
                required.to_string()
            } else {
                format!("{required} to {}", usage.args.len())
            },
            args.len(),
            line(usage)
        ));
    }
    for (arg, given) in usage.args.iter().zip(args) {
        let matches = anchored(&arg.pattern).is_ok_and(|pattern| pattern.is_match(given));
        if !matches {
            return Err(format!(
                "`{}` must match `{}`. Usage: {}",
                arg.name.trim(),
                arg.pattern,
                line(usage)
            ));
        }
    }
    Ok(())
}

/// The usage line, such as `<repo> [branch]`.
#[must_use]
pub fn line(usage: &Usage) -> String {
    if usage.args.is_empty() {
        return String::from("no arguments");
    }
    usage
        .args
        .iter()
        .map(|arg| {
            if arg.required {
                format!("<{}>", arg.name.trim())
            } else {
                format!("[{}]", arg.name.trim())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `usage` names the exit code `code`.
#[must_use]
pub fn names_exit(usage: &Usage, code: i32) -> bool {
    usage.exits.iter().any(|exit| i32::from(exit.code) == code)
}

#[cfg(test)]
mod tests;
