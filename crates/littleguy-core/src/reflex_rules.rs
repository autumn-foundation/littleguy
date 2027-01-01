//! The rules of a reflex (ADR `a-reflex-answers-a-move`).
//!
//! A reflex notices a move of the agent and adds a short text to the result
//! of that call. The config holds one `[[reflex]]` table for each:
//!
//! ```toml
//! [[reflex]]
//! name = "linker-fails"
//! when = { move = "fails", command = "cargo *", output = "linking with .* failed" }
//! then = { skill = "fix-linking" }
//! ```
//!
//! The reader is strict. An unknown key, a field that the move does not
//! have or a text that is too long refuses the whole list, with the reason.
//! So a rule never does less than its author reads in it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use regex::{Regex, RegexBuilder};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::moves::{Move, Outcome};

/// The most reflexes of one list.
pub const MAX_REFLEXES: usize = 16;

/// The most characters of a fixed text.
pub const MAX_TEXT_CHARS: usize = 600;

/// The most characters of a pattern in a rule.
pub const MAX_PATTERN_CHARS: usize = 300;

/// The most characters of a value that a placeholder brings.
pub const MAX_VALUE_CHARS: usize = 300;

/// The most subjects that one call gives to a reflex, such as the names
/// that one search looks for.
pub const MAX_SUBJECTS: usize = 3;

/// The most moves that a rule can count before it speaks.
pub const MAX_TIMES: u32 = 20;

/// The most bytes of an output that a pattern reads, from its end. A
/// failure shows at the end.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// The most memory of one compiled pattern, in bytes.
const MAX_REGEX_BYTES: usize = 256 * 1024;

/// What the agent did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// It searched files for a text.
    Searches,
    /// It read a file.
    Reads,
    /// It changed a file.
    Edits,
    /// It ran a command.
    Runs,
    /// It ran a command in a script that failed.
    Fails,
    /// It called a tool.
    Calls,
}

/// A move that a reflex looks for. Each field that is set must match.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawWhen {
    /// What the agent does: `searches`, `reads`, `edits`, `runs`, `fails`
    /// or `calls`.
    #[serde(rename = "move")]
    kind: Kind,
    /// For `searches`: a regular expression that the searched text matches.
    pattern: Option<String>,
    /// For `searches`: true takes only a search of code for a name, such as
    /// `route_gate`. False takes only the other searches.
    symbol: Option<bool>,
    /// For `searches`, `reads` and `edits`: the path. A `*` stands for any
    /// text.
    path: Option<String>,
    /// For `runs` and `fails`: the command, such as `cargo *`. A `*` stands
    /// for any text.
    command: Option<String>,
    /// For `runs` and `fails`: a regular expression that the output
    /// matches.
    output: Option<String>,
    /// For `calls`: the name of the tool. A `*` stands for any text.
    tool: Option<String>,
    /// The reflex speaks at this move on the same subject in one task, such
    /// as the third edit of one file. The default is the first.
    #[schemars(range(min = 1, max = 20))]
    times: Option<u32>,
}

/// A move that should come after a reflex, or no longer come. Each field
/// that is set must match.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawAim {
    /// What the agent does: `searches`, `reads`, `edits`, `runs`, `fails`
    /// or `calls`.
    #[serde(rename = "move")]
    kind: Kind,
    /// For `searches`: a regular expression that the searched text matches.
    pattern: Option<String>,
    /// For `searches`: true takes only a search of code for a name. False
    /// takes only the other searches.
    symbol: Option<bool>,
    /// For `searches`, `reads` and `edits`: the path. A `*` stands for any
    /// text.
    path: Option<String>,
    /// For `runs` and `fails`: the command. A `*` stands for any text.
    command: Option<String>,
    /// For `runs` and `fails`: a regular expression that the output
    /// matches.
    output: Option<String>,
    /// For `calls`: the name of the tool. A `*` stands for any text.
    tool: Option<String>,
}

impl From<RawAim> for RawWhen {
    fn from(aim: RawAim) -> Self {
        Self {
            kind: aim.kind,
            pattern: aim.pattern,
            symbol: aim.symbol,
            path: aim.path,
            command: aim.command,
            output: aim.output,
            tool: aim.tool,
            times: None,
        }
    }
}

/// A tool call that a reflex makes for its text.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    /// The name of the tool. It must only read.
    pub tool: String,
    /// The arguments, each one a text. `{symbols}`, `{pattern}`, `{path}`,
    /// `{command}` and `{repo}` take their values from the call that the
    /// reflex answers.
    #[serde(default, rename = "with")]
    pub arguments: BTreeMap<String, String>,
}

/// What a reflex adds to the result: exactly one of the three.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawThen {
    /// The name of a skill. The result then names it and says what it is
    /// for.
    skill: Option<String>,
    /// A fixed text of at most 600 characters.
    say: Option<String>,
    /// The answer of a tool that only reads.
    ask: Option<Ask>,
}

/// One reflex: when the agent does this, its result also gets that.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawReflex {
    /// The name, of lower case letters, digits, `_` and `-`. Its switch and
    /// its numbers on the Reflexes page belong to it.
    name: String,
    /// The move that it answers.
    when: RawWhen,
    /// What it adds to the result.
    then: RawThen,
    /// What the agent should do after it, in the same task. It shows
    /// whether the text changes anything. A reflex with a skill expects
    /// that the agent loads it.
    expect: Option<RawAim>,
    /// What the agent should no longer do after it, in the same task.
    expect_none: Option<RawAim>,
}

impl RawThen {
    /// What names the skill `name`.
    pub(crate) fn skill(name: &str) -> Self {
        Self {
            skill: Some(name.to_owned()),
            say: None,
            ask: None,
        }
    }

    /// Whether it is a fixed text and nothing else.
    pub(crate) const fn only_says(&self) -> bool {
        self.say.is_some() && self.skill.is_none() && self.ask.is_none()
    }
}

impl RawReflex {
    pub(crate) const fn new(
        name: String,
        when: RawWhen,
        then: RawThen,
        expect: Option<RawAim>,
        expect_none: Option<RawAim>,
    ) -> Self {
        Self {
            name,
            when,
            then,
            expect,
            expect_none,
        }
    }
}

/// A compiled pattern. Two patterns are equal when their texts are.
#[derive(Debug, Clone)]
struct Pattern(Regex);

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

impl Eq for Pattern {}

/// The move that a rule looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When {
    kind: Kind,
    pattern: Option<Pattern>,
    symbol: Option<bool>,
    path: Option<String>,
    command: Option<String>,
    output: Option<Pattern>,
    tool: Option<String>,
    /// The reflex speaks at this move on one subject.
    pub times: u32,
}

impl When {
    /// Whether the rule needs the result of the call.
    #[must_use]
    pub const fn needs_outcome(&self) -> bool {
        matches!(self.kind, Kind::Fails) || self.output.is_some()
    }

    /// Whether `made` is the move of this rule. `outcome` is how the call
    /// ended, when it ran a script. The count of `times` is up to the
    /// caller.
    #[must_use]
    pub fn matches(&self, made: &Move, outcome: Option<&Outcome>) -> bool {
        let glob = |rule: Option<&String>, text: &str| rule.is_none_or(|rule| glob(rule, text));
        match (self.kind, made) {
            (Kind::Searches, Move::Searches(search)) => {
                let text = |re: &Pattern| search.patterns.iter().any(|text| re.0.is_match(text));
                let path = |rule: &String| {
                    search.paths.iter().any(|path| self::glob(rule, path))
                        || (search.paths.is_empty() && self::glob(rule, ""))
                };
                self.pattern.as_ref().is_none_or(text)
                    && self.path.as_ref().is_none_or(path)
                    && self.symbol.is_none_or(|wanted| {
                        wanted == (search.in_code() && !search.symbols().is_empty())
                    })
            }
            (Kind::Reads, Move::Reads(path)) | (Kind::Edits, Move::Edits(path)) => {
                glob(self.path.as_ref(), path)
            }
            (Kind::Runs | Kind::Fails, Move::Runs(command)) => {
                let printed = |re: &Pattern| {
                    outcome.is_some_and(|out| re.0.is_match(tail(&out.output, MAX_OUTPUT_BYTES)))
                };
                glob(self.command.as_ref(), command)
                    && (self.kind == Kind::Runs || outcome.is_some_and(|out| out.failed))
                    && self.output.as_ref().is_none_or(printed)
            }
            (Kind::Calls, Move::Calls(tool)) => glob(self.tool.as_ref(), tool),
            _ => false,
        }
    }

    /// Whether only the result of the call can say if `made` is the move of
    /// this rule.
    #[must_use]
    pub fn waits_for(&self, made: &Move) -> bool {
        let Move::Runs(command) = made else {
            return false;
        };
        let named = self.command.as_ref();
        self.needs_outcome() && named.is_none_or(|rule| glob(rule, command))
    }

    /// What `made` is about. A reflex speaks once for each subject in an op.
    /// A search for names has each name as a subject.
    #[must_use]
    pub fn subjects(&self, made: &Move) -> Vec<String> {
        match made {
            Move::Searches(search) if self.symbol == Some(true) => search.symbols(),
            Move::Searches(search) => vec![search.patterns.join(" ")],
            Move::Reads(text) | Move::Edits(text) | Move::Runs(text) | Move::Calls(text) => {
                vec![text.clone()]
            }
        }
    }

    /// Whether a call of `tool` can hold this move. Some tools never
    /// search, so a reflex on searches never answers them.
    #[must_use]
    pub fn can_meet(&self, tool: &str) -> bool {
        let script = matches!(tool, "run_code" | "start_job" | "editor_run");
        match self.kind {
            Kind::Searches => script || tool == "grep_files",
            Kind::Reads => matches!(tool, "read_file" | "project_read" | "editor_read"),
            Kind::Edits => matches!(
                tool,
                "write_file" | "delete_file" | "editor_edit" | "project_edit"
            ),
            // The result of `start_job` says nothing about the output.
            Kind::Runs | Kind::Fails => script && !(self.needs_outcome() && tool == "start_job"),
            Kind::Calls => self.tool.as_ref().is_none_or(|rule| glob(rule, tool)),
        }
    }

    /// The move in words, after "the assistant".
    #[must_use]
    pub fn words(&self) -> String {
        let named = |name: Option<&String>, other: &str| {
            name.map_or_else(|| other.to_owned(), |name| format!("`{name}`"))
        };
        let mut text = match self.kind {
            Kind::Searches => {
                let mut text = String::from(match self.symbol {
                    Some(true) => "searches the code for a name",
                    Some(false) => "searches files for other text than a name",
                    None => "searches files",
                });
                if let Some(pattern) = &self.pattern {
                    let _ = write!(text, " that matches `{}`", pattern.0.as_str());
                }
                if let Some(path) = &self.path {
                    let _ = write!(text, " in `{path}`");
                }
                text
            }
            Kind::Reads => format!("reads {}", named(self.path.as_ref(), "a file")),
            Kind::Edits => format!("changes {}", named(self.path.as_ref(), "a file")),
            Kind::Runs => format!("runs {}", named(self.command.as_ref(), "a command")),
            Kind::Fails => format!(
                "runs {} in a script that fails",
                named(self.command.as_ref(), "a command")
            ),
            Kind::Calls => format!("calls {}", named(self.tool.as_ref(), "a tool")),
        };
        if let Some(output) = &self.output {
            let _ = write!(text, ", and the output matches `{}`", output.0.as_str());
        }
        if self.times > 1 {
            let _ = write!(text, ", {} times", self.times);
        }
        text
    }
}

/// The subjects of `made`, the moves of one call that `when` matches, on
/// which the rule speaks now. `count` adds one to the times that the task
/// met a subject, and returns the new number.
///
/// One call counts once for a subject. The names over [`MAX_SUBJECTS`] are
/// not counted, so a later call can ask about them.
pub fn fresh<'a>(
    when: &When,
    made: impl Iterator<Item = &'a Move>,
    mut count: impl FnMut(&str) -> u32,
) -> Vec<(&'a Move, String)> {
    let mut fresh: Vec<(&Move, String)> = Vec::new();
    let mut counted: Vec<String> = Vec::new();
    for (made, subject) in
        made.flat_map(|made| when.subjects(made).into_iter().map(move |one| (made, one)))
    {
        if fresh.len() == MAX_SUBJECTS {
            break;
        }
        if counted.contains(&subject) {
            continue;
        }
        counted.push(subject.clone());
        if count(&subject) == when.times {
            fresh.push((made, subject));
        }
    }
    fresh
}

/// What a reflex adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Then {
    /// The name of a skill and its description.
    Skill(String),
    /// A fixed text.
    Say(String),
    /// The answer of a read-only tool.
    Ask(Ask),
}

impl Then {
    /// What the reflex adds in words, after "the result also".
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Skill(skill) => format!("names the skill `{skill}`"),
            Self::Say(text) => format!("says: {text}"),
            Self::Ask(ask) => format!("gets the answer of `{}`", ask.tool),
        }
    }
}

/// What should come after a reflex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// The agent loads this skill.
    Loads(String),
    /// The agent makes this move.
    Follows(When),
    /// The agent does not make this move.
    Stops(When),
}

impl Expect {
    /// Whether the thing that the log counts is the one that should come.
    /// For [`Expect::Stops`], it is the one that should not.
    #[must_use]
    pub const fn wants_it(&self) -> bool {
        !matches!(self, Self::Stops(_))
    }

    /// The aim in words, as a sentence with no full stop.
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Loads(skill) => {
                format!("the assistant loads the skill `{skill}` in that task")
            }
            Self::Follows(when) => {
                format!("later in that task, the assistant {}", when.words())
            }
            Self::Stops(when) => format!(
                "from then on, no call of that task is one where the assistant {}",
                when.words()
            ),
        }
    }
}

/// One reflex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reflex {
    /// Its name, unique in its list. The one of a skill is
    /// `<skill>/<name>`.
    pub name: String,
    /// What it notices.
    pub when: When,
    /// What it adds.
    pub then: Then,
    /// What should come after it.
    pub expect: Expect,
}

impl Reflex {
    /// Whether the reflex needs the repository of the call. It then
    /// answers only a call that names a project.
    #[must_use]
    pub fn needs_repo(&self) -> bool {
        match &self.then {
            Then::Skill(_) => false,
            Then::Say(text) => text.contains("{repo}"),
            Then::Ask(ask) => ask.arguments.values().any(|text| text.contains("{repo}")),
        }
    }

    /// Everything that the reflex does, as one text. A change of it starts
    /// a new measure.
    #[must_use]
    pub fn words(&self) -> String {
        let mut text = format!(
            "{}\n{}\n{}",
            self.when.words(),
            self.then.words(),
            self.expect.words()
        );
        if let Then::Ask(ask) = &self.then {
            for (key, value) in &ask.arguments {
                let _ = write!(text, "\n{key}={value}");
            }
        }
        text
    }
}

/// The values that a call gives to the placeholders of a text. None comes
/// from its result, so a page or a log cannot put a word in the text of a
/// reflex.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values {
    /// The subjects that are new in the op, with a space between them.
    pub subjects: String,
    /// The repository of the project that the call names.
    pub repo: String,
    /// The move that matched.
    pub made: Option<Move>,
}

/// The placeholders that a text can hold.
const PLACEHOLDERS: [&str; 5] = ["symbols", "pattern", "path", "command", "repo"];

impl Values {
    fn of(&self, name: &str) -> String {
        match (name, &self.made) {
            ("symbols", _) => self.subjects.clone(),
            ("repo", _) => self.repo.clone(),
            ("pattern", Some(Move::Searches(search))) => search.patterns.join(" "),
            ("path", Some(Move::Searches(search))) => search.paths.join(" "),
            ("path", Some(Move::Reads(path) | Move::Edits(path))) => path.clone(),
            ("command", Some(Move::Runs(command))) => command.clone(),
            _ => String::new(),
        }
    }

    /// `text` with each placeholder filled. The text is read once, so a
    /// value never brings a placeholder.
    #[must_use]
    pub fn fill(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let name = PLACEHOLDERS.into_iter().find(|name| {
                after
                    .strip_prefix(name)
                    .is_some_and(|end| end.starts_with('}'))
            });
            if let Some(name) = name {
                out.push_str(&plain(&self.of(name)));
                rest = &after[name.len() + 1..];
            } else {
                out.push('{');
                rest = after;
            }
        }
        out.push_str(rest);
        out
    }

    /// The fixed text `text`, filled and cut to its limit.
    #[must_use]
    pub fn say(&self, text: &str) -> String {
        clip(&self.fill(text), MAX_TEXT_CHARS)
    }

    /// The arguments of the call of `ask`.
    #[must_use]
    pub fn ask(&self, ask: &Ask) -> serde_json::Map<String, serde_json::Value> {
        ask.arguments
            .iter()
            .map(|(key, text)| (key.clone(), self.fill(text).into()))
            .collect()
    }
}

/// The reflexes of the list `raw`.
///
/// # Errors
///
/// Returns why a reflex is not valid, with its name.
pub fn reflexes(raw: Vec<RawReflex>) -> Result<Vec<Reflex>, String> {
    if raw.len() > MAX_REFLEXES {
        return Err(format!("a config holds at most {MAX_REFLEXES} reflexes"));
    }
    let mut names = BTreeSet::new();
    raw.into_iter()
        .map(|raw| {
            let name = raw.name.clone();
            if !names.insert(name.clone()) {
                return Err(format!("two reflexes have the name {name:?}"));
            }
            reflex(raw).map_err(|reason| format!("{name:?}: {reason}"))
        })
        .collect()
}

fn reflex(raw: RawReflex) -> Result<Reflex, String> {
    if !is_name(&raw.name) {
        return Err(String::from("a name is 1 to 64 of a-z, 0-9, `_` and `-`"));
    }
    let when = when(raw.when, "when")?;
    let then = then(raw.then, &when)?;
    let expect = match (raw.expect, raw.expect_none, &then) {
        (Some(_), Some(_), _) => {
            return Err(String::from("it has both `expect` and `expect_none`"));
        }
        (Some(rule), None, _) => Expect::Follows(self::when(rule.into(), "expect")?),
        (None, Some(rule), _) => Expect::Stops(self::when(rule.into(), "expect_none")?),
        (None, None, Then::Skill(skill)) => Expect::Loads(skill.clone()),
        // With no aim, nobody could see whether the text helps.
        (None, None, Then::Say(_) | Then::Ask(_)) => {
            return Err(String::from(
                "`say` and `ask` need an `expect` or an `expect_none`",
            ));
        }
    };
    Ok(Reflex {
        name: raw.name,
        when,
        then,
        expect,
    })
}

fn then(raw: RawThen, when: &When) -> Result<Then, String> {
    match (raw.skill, raw.say, raw.ask) {
        (Some(skill), None, None) if is_name(&skill) => Ok(Then::Skill(skill)),
        (Some(skill), None, None) => Err(format!("{skill:?} is no name of a skill")),
        (None, Some(text), None) => {
            if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
                return Err(format!("`say` is 1 to {MAX_TEXT_CHARS} characters"));
            }
            placeholders(&text, when)?;
            Ok(Then::Say(text))
        }
        (None, None, Some(ask)) => {
            if ask.tool.trim().is_empty() {
                return Err(String::from("`ask` names no tool"));
            }
            for text in ask.arguments.values() {
                if text.chars().count() > MAX_TEXT_CHARS {
                    return Err(format!(
                        "an argument of `ask` is at most {MAX_TEXT_CHARS} characters"
                    ));
                }
                placeholders(text, when)?;
            }
            Ok(Then::Ask(ask))
        }
        _ => Err(String::from(
            "`then` takes exactly one of `skill`, `say` and `ask`",
        )),
    }
}

/// Refuses a placeholder that a move of `when` cannot fill.
fn placeholders(text: &str, when: &When) -> Result<(), String> {
    let fits = |name: &str| match name {
        "symbols" => when.symbol == Some(true),
        "pattern" => when.kind == Kind::Searches,
        "path" => matches!(when.kind, Kind::Searches | Kind::Reads | Kind::Edits),
        "command" => matches!(when.kind, Kind::Runs | Kind::Fails),
        _ => true,
    };
    PLACEHOLDERS
        .into_iter()
        .find(|name| text.contains(&format!("{{{name}}}")) && !fits(name))
        .map_or(Ok(()), |name| {
            Err(format!("`{{{name}}}` has no value for this move"))
        })
}

fn when(raw: RawWhen, key: &str) -> Result<When, String> {
    let kind = raw.kind;
    let search = kind == Kind::Searches;
    let runs = matches!(kind, Kind::Runs | Kind::Fails);
    let wrong = [
        ("pattern", raw.pattern.is_some() && !search),
        ("symbol", raw.symbol.is_some() && !search),
        (
            "path",
            raw.path.is_some() && !(search || matches!(kind, Kind::Reads | Kind::Edits)),
        ),
        ("command", raw.command.is_some() && !runs),
        ("output", raw.output.is_some() && !runs),
        ("tool", raw.tool.is_some() && kind != Kind::Calls),
    ];
    if let Some((field, _)) = wrong.into_iter().find(|(_, wrong)| *wrong) {
        return Err(format!("`{key}`: this move has no `{field}`"));
    }
    if kind == Kind::Calls && raw.tool.is_none() {
        return Err(format!("`{key}`: `calls` needs a `tool`"));
    }
    let times = raw.times.unwrap_or(1);
    if !(1..=MAX_TIMES).contains(&times) {
        return Err(format!("`{key}`: `times` is 1 to {MAX_TIMES}"));
    }
    for (field, text) in [
        ("path", &raw.path),
        ("command", &raw.command),
        ("tool", &raw.tool),
    ] {
        if text
            .as_ref()
            .is_some_and(|text| text.is_empty() || text.chars().count() > MAX_PATTERN_CHARS)
        {
            return Err(format!(
                "`{key}`: `{field}` is 1 to {MAX_PATTERN_CHARS} characters"
            ));
        }
    }
    let regex = |field: &str, text: Option<String>| {
        text.map(|text| compile(&text).map_err(|why| format!("`{key}`: `{field}`: {why}")))
            .transpose()
    };
    Ok(When {
        kind,
        pattern: regex("pattern", raw.pattern)?,
        symbol: raw.symbol,
        path: raw.path,
        command: raw.command,
        output: regex("output", raw.output)?,
        tool: raw.tool,
        times,
    })
}

fn compile(text: &str) -> Result<Pattern, String> {
    if text.is_empty() || text.chars().count() > MAX_PATTERN_CHARS {
        return Err(format!("a pattern is 1 to {MAX_PATTERN_CHARS} characters"));
    }
    RegexBuilder::new(text)
        .size_limit(MAX_REGEX_BYTES)
        .build()
        .map(Pattern)
        .map_err(|error| error.to_string())
}

/// Whether `name` is 1 to 64 of a-z, 0-9, `_` and `-`, as the engine names
/// a skill.
fn is_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Whether `rule` covers the whole `text`. A `*` stands for any text.
#[must_use]
pub fn glob(rule: &str, text: &str) -> bool {
    let mut parts = rule.split('*');
    let Some(rest) = parts.next().and_then(|first| text.strip_prefix(first)) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    // The first place of each part leaves the most text for the others.
    middle
        .iter()
        .try_fold(rest, |rest, part| {
            rest.find(part).map(|at| &rest[at + part.len()..])
        })
        .is_some_and(|rest| rest.ends_with(last))
}

/// `value` on one line, with no control character, clipped.
fn plain(value: &str) -> String {
    let line: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    clip(line.trim(), MAX_VALUE_CHARS)
}

/// The first `most` characters of `text`.
fn clip(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// The last `most` bytes of `text`, at a character bound.
fn tail(text: &str, most: usize) -> &str {
    let from = text.len().saturating_sub(most);
    &text[text.ceil_char_boundary(from)..]
}

#[cfg(test)]
mod tests;
