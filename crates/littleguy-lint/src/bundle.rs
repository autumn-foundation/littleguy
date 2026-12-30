//! The typed prompt: what one model request holds.

use std::fmt;

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

/// The role that a part has in the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The system or developer prompt.
    System,
    /// A user message.
    User,
    /// An answer of the model.
    Assistant,
    /// A tool result. The API marks it as data.
    Tool,
}

impl fmt::Display for Role {
    /// The name of the role in a bundle.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        })
    }
}

/// How a part changes from one request to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stability {
    /// The same bytes in each request.
    Static,
    /// A turn of the conversation. It stays as it is once it is sent.
    Turn,
    /// It can change on any request: a clock, a memory block, a plan.
    Volatile,
}

/// Who wrote a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    /// The owner, the harness or the model.
    Owner,
    /// Anyone else: a web page, a board post, a file from outside.
    Outside,
}

/// What a text is for. The structure rules depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The core system prompt of an agent, or the template of one.
    Charter,
    /// Standing instructions of a project: `AGENTS.md` or `CLAUDE.md`.
    Project,
    /// A `SKILL.md`, which loads on demand.
    Skill,
    /// Any other text. No structure rule reads it.
    Other,
}

/// One part of the request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Segment {
    /// The name of the part in a finding: a path, or a name such as
    /// `memory`.
    pub origin: String,
    /// The role.
    pub role: Role,
    /// How it changes.
    pub stability: Stability,
    /// Who wrote it.
    pub trust: Trust,
    /// What it is for.
    pub kind: Kind,
    /// The text.
    pub text: String,
}

/// One tool that the model sees.
#[derive(Debug, Clone, Deserialize)]
pub struct Tool {
    /// The name.
    pub name: String,
    /// What the model reads about it.
    #[serde(default)]
    pub description: String,
    /// The JSON Schema of the input, as the bytes that go out. The cache
    /// sees bytes, so an order of keys that changes is a miss.
    #[serde(alias = "inputSchema", alias = "parameters")]
    pub input_schema: Box<RawValue>,
}

impl Tool {
    /// The schema as a value, or `Null` for a schema that does not parse.
    pub(crate) fn schema(&self) -> Value {
        serde_json::from_str(self.input_schema.get()).unwrap_or(Value::Null)
    }

    /// The name of the tool in a finding.
    pub(crate) fn origin(&self) -> String {
        format!("tool {}", self.name)
    }
}

/// The prompt of one request.
///
/// The parts are one list in the order of the request. Two lists, one
/// static and one volatile, could not show a volatile part that comes too
/// early.
///
/// Another key fails. A raw API request holds its prompt in `system` and
/// `messages`, and a check that skips them would pass it unread.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptBundle {
    /// The parts of the request, in order.
    #[serde(default)]
    pub segments: Vec<Segment>,
    /// The skills that the agent can load. They are not in the request.
    #[serde(default)]
    pub skills: Vec<Segment>,
    /// The tools, in order. They come before every part.
    #[serde(default)]
    pub tools: Vec<Tool>,
}

impl PromptBundle {
    /// A bundle of one text that the owner wrote.
    #[must_use]
    pub fn of_text(kind: Kind, origin: &str, text: &str) -> Self {
        let segment = Segment {
            origin: origin.to_owned(),
            role: Role::System,
            stability: Stability::Static,
            trust: Trust::Owner,
            kind,
            text: text.to_owned(),
        };
        let (segments, skills) = if kind == Kind::Skill {
            (Vec::new(), vec![segment])
        } else {
            (vec![segment], Vec::new())
        };
        Self {
            segments,
            skills,
            tools: Vec::new(),
        }
    }
}
