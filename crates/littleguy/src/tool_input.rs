//! Optional fields of a tool input (issue 141).
//!
//! A null field counts as an absent field. These readers refuse a field of
//! another type, so a model that sends `"60"` for a number reads why.
//! Before this, `plan`, `propose_patch` and `read_note` dropped such a
//! field and reported success.

use autumn_harvest_agent::{AgentError, ErrorKind};
#[cfg(any(feature = "plans", feature = "patches"))]
use littleguy_core::tool_args::whole;
use serde_json::Value;

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The integer in field `name` of `input`. An absent or null field gives
/// `None`.
///
/// # Errors
///
/// Returns a `Tool` error when the field is not null and not an integer
/// that fits in an `i64`. `60.0` is an integer, as JSON Schema says.
#[cfg(any(feature = "plans", feature = "patches"))]
pub fn optional_whole(input: &Value, name: &str) -> Result<Option<i64>, AgentError> {
    match &input[name] {
        Value::Null => Ok(None),
        value => whole(value).map(Some).ok_or_else(|| {
            refuse(format!(
                "`{name}` must be an integer, such as 60 and not \"60\", or absent"
            ))
        }),
    }
}

/// The flag in field `name` of `input`. An absent or null flag is false.
///
/// # Errors
///
/// Returns a `Tool` error when the field is not null and not `true` or
/// `false`.
#[cfg(feature = "plans")]
pub fn flag(input: &Value, name: &str) -> Result<bool, AgentError> {
    match &input[name] {
        Value::Null => Ok(false),
        value => value
            .as_bool()
            .ok_or_else(|| refuse(format!("`{name}` must be true or false, or absent"))),
    }
}

/// The text in field `name` of `input`. An absent or null field gives
/// `None`.
///
/// # Errors
///
/// Returns a `Tool` error when the field is not null and not text.
#[cfg(any(feature = "patches", feature = "notes"))]
pub fn optional_text<'a>(input: &'a Value, name: &str) -> Result<Option<&'a str>, AgentError> {
    match &input[name] {
        Value::Null => Ok(None),
        value => value
            .as_str()
            .map(Some)
            .ok_or_else(|| refuse(format!("`{name}` must be text, or absent"))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[cfg(any(feature = "plans", feature = "patches"))]
    #[test]
    fn an_integer_passes_and_null_is_absent() {
        let input =
            json!({"a": 7, "b": null, "c": -2, "f": 60.0, "min": i64::MIN, "max": i64::MAX});
        assert_eq!(optional_whole(&input, "a").unwrap(), Some(7));
        assert_eq!(optional_whole(&input, "b").unwrap(), None);
        assert_eq!(optional_whole(&input, "c").unwrap(), Some(-2));
        assert_eq!(optional_whole(&input, "f").unwrap(), Some(60));
        assert_eq!(optional_whole(&input, "min").unwrap(), Some(i64::MIN));
        assert_eq!(optional_whole(&input, "max").unwrap(), Some(i64::MAX));
        assert_eq!(optional_whole(&input, "none").unwrap(), None);
    }

    #[cfg(any(feature = "plans", feature = "patches"))]
    #[test]
    fn another_type_is_refused() {
        let input = json!({"a": 1.5, "b": "60", "c": true, "d": [1], "e": u64::MAX});
        for name in ["a", "b", "c", "d", "e"] {
            let error = optional_whole(&input, name).unwrap_err();
            assert!(error.message().contains(&format!("`{name}`")), "{error}");
        }
    }

    #[cfg(feature = "plans")]
    #[test]
    fn a_flag_is_true_or_false_or_absent() {
        let input = json!({"t": true, "f": false, "n": null, "s": "true", "one": 1});
        assert!(flag(&input, "t").unwrap());
        assert!(!flag(&input, "f").unwrap());
        assert!(!flag(&input, "n").unwrap());
        assert!(!flag(&input, "none").unwrap());
        assert!(flag(&input, "s").is_err());
        assert!(flag(&input, "one").is_err());
    }

    #[cfg(any(feature = "patches", feature = "notes"))]
    #[test]
    fn text_is_text_or_absent() {
        let input = json!({"t": "abc", "n": null, "num": 7, "list": ["abc"]});
        assert_eq!(optional_text(&input, "t").unwrap(), Some("abc"));
        assert_eq!(optional_text(&input, "n").unwrap(), None);
        assert_eq!(optional_text(&input, "none").unwrap(), None);
        assert!(optional_text(&input, "num").is_err());
        assert!(optional_text(&input, "list").is_err());
    }
}
