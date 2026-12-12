//! The input, the paging and the schema of a discover tool:
//! `discover_tools` (ADR `tools-behind-a-catalog`) and `discover_skills`
//! (ADR `skills-behind-a-catalog`). Each feature builds alone, so the two
//! tools share this module and not one of their own.

use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::catalog::{self as kernel, DEFAULT_LIMIT, MAX_LIMIT};
use serde_json::{Value, json};

/// A tool error with `message`.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The text field `key` of `input`, when it is there.
fn text_field<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, AgentError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(refuse(format!("`{key}` must be text"))),
    }
}

/// The input of a discover call: `discover_tools` or `discover_skills`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask<'a> {
    /// The words to find. Empty lists the whole catalog.
    pub query: &'a str,
    /// The most matches to return.
    pub limit: usize,
    /// The number of matches to skip.
    pub offset: usize,
}

impl<'a> Ask<'a> {
    /// The ask of `input`. A call with no query gets [`MAX_LIMIT`] by
    /// default, so it lists a catalog of that size whole.
    pub fn parse(input: &'a Value) -> Result<Self, AgentError> {
        let query = text_field(input, "query")?.unwrap_or_default();
        let limit = match input.get("limit") {
            None | Some(Value::Null) => kernel::default_limit(kernel::has_words(query)),
            Some(value) => value
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| refuse(format!("`limit` must be from 1 to {MAX_LIMIT}")))?,
        };
        let offset = match input.get("offset") {
            None | Some(Value::Null) => 0,
            Some(value) => value
                .as_u64()
                .and_then(|offset| usize::try_from(offset).ok())
                .ok_or_else(|| refuse("`offset` must be a whole number, 0 or more"))?,
        };
        Ok(Self {
            query,
            limit,
            offset,
        })
    }

    /// The page of `total` matches that this ask lists.
    pub const fn page(&self, total: usize) -> (usize, usize) {
        kernel::page(total, self.offset, self.limit)
    }
}

/// The hint of a page that lists `start..end` of `total` matches, when a
/// match is left out. `tool` names the discover tool.
pub fn more_hint(tool: &str, start: usize, end: usize, total: usize) -> Option<String> {
    if end < total {
        Some(format!(
            "{} more. Call {tool} again with the same query and offset {end} to list them.",
            total - end
        ))
    } else if start == end && total > 0 {
        Some(format!(
            "The offset is past the last match. Give an offset below {total}."
        ))
    } else {
        None
    }
}

/// The JSON schema of a discover tool: `query`, `limit` and `offset`.
/// `what` names the items, such as "tools".
pub fn discover_schema(what: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": format!(
                    "Words to find. Give no query to list all {what}."
                ),
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_LIMIT,
                "description": format!(
                    "The most {what} to return. The default is {MAX_LIMIT} with no \
                     query, and {DEFAULT_LIMIT} with a query."
                ),
            },
            "offset": {
                "type": "integer",
                "minimum": 0,
                "description": format!(
                    "The number of {what} to skip. To list the rest, give the offset \
                     that `next` names. The default is 0."
                ),
            },
        },
    })
}
