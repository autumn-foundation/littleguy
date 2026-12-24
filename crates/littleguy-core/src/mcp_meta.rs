//! The `_meta` fields that each MCP `tools/call` of a run carries (ADR
//! `lessons-prove-their-gain`).
//!
//! An eval trial of a lesson draft of zerg runs in two arms. The gateway
//! of zerg serves the lesson to one arm and not to the other, and it tells
//! the arms apart by a marker in `_meta`. lg passes the marker through and
//! never reads it.
//!
//! The trace context of the run rides in the same `_meta` (ADR
//! `opentelemetry`). So a field may not take a name of
//! [`crate::trace_context::FIELDS`]: the run refuses it at its start, not
//! at its first call.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Why a `_meta` field is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetaError {
    /// The key is empty.
    #[error("a meta key is empty")]
    EmptyKey,
    /// The value of the key is empty.
    #[error("the meta field {0} has no value")]
    EmptyValue(String),
    /// The key holds `=`, so `KEY=VALUE` cannot name it.
    #[error("the meta key {0:?} holds `=`")]
    Equals(String),
    /// The key or its value holds a control character.
    #[error("the meta field {0:?} holds a control character")]
    Control(String),
    /// The key is a field of the trace context.
    #[error("the meta key {0} is a field of the trace context, which the run sets itself")]
    Trace(String),
    /// The key comes twice.
    #[error("the meta key {0} comes twice")]
    Repeated(String),
    /// The text is not `KEY=VALUE`.
    #[error("a meta field is KEY=VALUE, and {0:?} has no `=`")]
    NoEquals(String),
}

/// The `_meta` fields of a run, each checked. It is empty by default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "BTreeMap<String, String>",
    into = "BTreeMap<String, String>"
)]
pub struct McpMeta(BTreeMap<String, String>);

impl McpMeta {
    /// The fields of `fields`, each checked.
    ///
    /// # Errors
    ///
    /// Returns the first field that [`refusal`] refuses.
    pub fn new(fields: BTreeMap<String, String>) -> Result<Self, MetaError> {
        for (key, value) in &fields {
            if let Some(error) = refusal(key, value) {
                return Err(error);
            }
        }
        Ok(Self(fields))
    }

    /// The fields of `pairs`, each `KEY=VALUE`, as `lg run --mcp-meta`
    /// takes them.
    ///
    /// # Errors
    ///
    /// Returns an error for a text with no `=`, a key that comes twice, or
    /// a field that [`refusal`] refuses.
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = &'a str>) -> Result<Self, MetaError> {
        let mut fields = BTreeMap::new();
        for pair in pairs {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| MetaError::NoEquals(pair.to_owned()))?;
            if fields.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(MetaError::Repeated(key.to_owned()));
            }
        }
        Self::new(fields)
    }

    /// The fields, by key.
    #[must_use]
    pub const fn fields(&self) -> &BTreeMap<String, String> {
        &self.0
    }

    /// Whether it has no field.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each field as `KEY=VALUE`, in key order, as `lg run --mcp-meta`
    /// takes it.
    #[must_use]
    pub fn pairs(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect()
    }
}

impl TryFrom<BTreeMap<String, String>> for McpMeta {
    type Error = MetaError;

    fn try_from(fields: BTreeMap<String, String>) -> Result<Self, Self::Error> {
        Self::new(fields)
    }
}

impl From<McpMeta> for BTreeMap<String, String> {
    fn from(meta: McpMeta) -> Self {
        meta.0
    }
}

/// Why the field `key` with `value` may not ride in `_meta`, or `None`.
///
/// Neither may be empty or blank, or hold a control character. The key
/// holds no `=`, and it is not a field of the trace context, in any case.
#[must_use]
pub fn refusal(key: &str, value: &str) -> Option<MetaError> {
    if key.trim().is_empty() {
        return Some(MetaError::EmptyKey);
    }
    if key.chars().chain(value.chars()).any(char::is_control) {
        return Some(MetaError::Control(key.to_owned()));
    }
    if key.contains('=') {
        return Some(MetaError::Equals(key.to_owned()));
    }
    if crate::trace_context::FIELDS
        .iter()
        .any(|field| field.eq_ignore_ascii_case(key.trim()))
    {
        return Some(MetaError::Trace(key.to_owned()));
    }
    if value.trim().is_empty() {
        return Some(MetaError::EmptyValue(key.to_owned()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_become_fields_and_back() {
        let meta = McpMeta::from_pairs(["zerg.dev/arm=s1.abc=", "b=2"]).unwrap();
        assert_eq!(
            meta.fields().get("zerg.dev/arm").map(String::as_str),
            Some("s1.abc="),
            "the value keeps each `=` after the first"
        );
        assert_eq!(meta.pairs(), ["b=2", "zerg.dev/arm=s1.abc="]);
        assert!(McpMeta::default().is_empty());
    }

    #[test]
    fn a_bad_field_is_refused() {
        for (pairs, error) in [
            (vec!["arm"], MetaError::NoEquals(String::from("arm"))),
            (vec!["=v"], MetaError::EmptyKey),
            (vec!["k="], MetaError::EmptyValue(String::from("k"))),
            (vec!["k= "], MetaError::EmptyValue(String::from("k"))),
            (vec!["k=a\nb"], MetaError::Control(String::from("k"))),
            (vec!["k\u{7}=v"], MetaError::Control(String::from("k\u{7}"))),
            (
                vec!["traceparent=00-x"],
                MetaError::Trace(String::from("traceparent")),
            ),
            (
                vec!["TraceState=a"],
                MetaError::Trace(String::from("TraceState")),
            ),
            (vec!["k=1", "k=2"], MetaError::Repeated(String::from("k"))),
        ] {
            assert_eq!(McpMeta::from_pairs(pairs), Err(error));
        }
        let mut fields = BTreeMap::new();
        fields.insert(String::from("a=b"), String::from("c"));
        assert_eq!(
            McpMeta::new(fields),
            Err(MetaError::Equals(String::from("a=b")))
        );
    }

    #[test]
    fn the_json_is_a_map_and_a_bad_map_does_not_read() {
        let meta = McpMeta::from_pairs(["arm=with"]).unwrap();
        let json = serde_json::to_string(&meta).unwrap();
        assert_eq!(json, r#"{"arm":"with"}"#);
        assert_eq!(serde_json::from_str::<McpMeta>(&json).unwrap(), meta);
        assert!(serde_json::from_str::<McpMeta>(r#"{"traceparent":"x"}"#).is_err());
    }
}
