//! The arguments of a tool call, with refusals that a model can act on.
//!
//! A model that leaves out a field fixes its call faster when the refusal
//! names the gap. "`message` is a string" reads as a rule, not as the
//! problem, and a model once spent two calls on it. So a refusal says
//! whether the field is missing or of another type, and what to give.

use serde_json::Value;

/// What `value` is, for a refusal: "a number", "a list" and the like.
#[must_use]
pub const fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// The string field `name` of `input`.
///
/// # Errors
///
/// Returns the refusal text when the field is missing or null, or holds
/// another type.
pub fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str, String> {
    match input.get(name) {
        Some(Value::String(text)) => Ok(text),
        None | Some(Value::Null) => Err(format!("`{name}` is missing: give it as a string")),
        Some(other) => Err(format!(
            "`{name}` is {}: give it as a string",
            kind_of(other)
        )),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_string_field_comes_back() {
        assert_eq!(
            text(&json!({"topic": "fix-login"}), "topic"),
            Ok("fix-login")
        );
        assert_eq!(text(&json!({"topic": ""}), "topic"), Ok(""));
    }

    #[test]
    fn a_missing_field_says_it_is_missing() {
        let error = text(&json!({"project": "lg"}), "message").unwrap_err();
        assert_eq!(error, "`message` is missing: give it as a string");
        let error = text(&json!({"message": null}), "message").unwrap_err();
        assert_eq!(error, "`message` is missing: give it as a string");
    }

    #[test]
    fn a_field_of_another_type_names_that_type() {
        let error = text(&json!({"topic": 7}), "topic").unwrap_err();
        assert_eq!(error, "`topic` is a number: give it as a string");
        let error = text(&json!({"topic": ["a"]}), "topic").unwrap_err();
        assert_eq!(error, "`topic` is a list: give it as a string");
        assert_eq!(kind_of(&json!(true)), "true or false");
        assert_eq!(kind_of(&json!({})), "an object");
    }

    #[test]
    fn input_that_is_no_object_is_missing_every_field() {
        let error = text(&json!("just text"), "topic").unwrap_err();
        assert_eq!(error, "`topic` is missing: give it as a string");
    }
}
