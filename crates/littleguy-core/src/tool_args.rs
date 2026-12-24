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

/// The largest float that [`whole`] reads: 2 to the power of 53. Past it, a
/// float cannot name each whole number.
const MAX_WHOLE_FLOAT: f64 = 9_007_199_254_740_992.0;

/// The whole number `value`, or `None`.
///
/// JSON Schema has no float type: an `integer` is any number with no
/// fraction, so `2.0` is one (issue #471). serde keeps `2.0` as a float, and
/// its `as_i64` drops it. Each tool reads its whole numbers here, so a call
/// that fits its schema is never refused.
#[must_use]
pub fn whole(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let float = value.as_f64()?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the filter keeps a value with no fraction in the range of i64"
        )]
        let whole = (value.is_f64() && float.fract() == 0.0 && float.abs() <= MAX_WHOLE_FLOAT)
            .then_some(float as i64);
        whole
    })
}

/// The whole number `value` of zero or more, or `None`. It reads `2.0` as
/// [`whole`] does.
#[must_use]
pub fn whole_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| whole(value).and_then(|n| u64::try_from(n).ok()))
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

/// The whole number field `name` of `input`, from 1 to `max`, or `default`
/// when the field is missing or null.
///
/// A number outside the range is refused, as the schema of the tool says.
/// A clamp would answer another question than the model asked.
///
/// # Errors
///
/// Returns the refusal text when the field holds another type, a fraction
/// or a number outside the range.
pub fn count(input: &Value, name: &str, default: u32, max: u32) -> Result<u32, String> {
    let given = match input.get(name) {
        None | Some(Value::Null) => return Ok(default),
        Some(given) => given,
    };
    whole_u64(given)
        .and_then(|count| u32::try_from(count).ok())
        .filter(|count| (1..=max).contains(count))
        .ok_or_else(|| {
            let is = match given {
                Value::Number(number) => number.to_string(),
                other => String::from(kind_of(other)),
            };
            let range = if max == u32::MAX {
                String::from("of at least 1")
            } else {
                format!("from 1 to {max}")
            };
            format!("`{name}` is {is}: give a whole number {range}")
        })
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
    fn a_count_in_range_comes_back_and_a_missing_one_is_the_default() {
        assert_eq!(count(&json!({}), "limit", 10, 50), Ok(10));
        assert_eq!(count(&json!({"limit": null}), "limit", 10, 50), Ok(10));
        for in_range in [1, 7, 50] {
            let input = json!({"limit": in_range});
            assert_eq!(count(&input, "limit", 10, 50), Ok(in_range));
        }
    }

    #[test]
    fn a_whole_number_reads_as_the_schema_does() {
        for (given, is) in [
            (json!(2), Some(2)),
            (json!(2.0), Some(2)),
            (json!(-3.0), Some(-3)),
            (json!(-0.0), Some(0)),
            (json!(i64::MIN), Some(i64::MIN)),
            (json!(9_007_199_254_740_992.0), Some(9_007_199_254_740_992)),
            (json!(9_007_199_254_740_994.0), None),
            (json!(1e300), None),
            (json!(u64::MAX), None),
            (json!(2.5), None),
            (json!("2"), None),
            (json!(null), None),
        ] {
            assert_eq!(whole(&given), is, "{given}");
        }
        assert_eq!(whole_u64(&json!(u64::MAX)), Some(u64::MAX));
        assert_eq!(whole_u64(&json!(7.0)), Some(7));
        assert_eq!(whole_u64(&json!(-1.0)), None);
        assert_eq!(whole_u64(&json!(-1)), None);
        assert_eq!(count(&json!({"limit": 7.0}), "limit", 10, 50), Ok(7));
    }

    #[test]
    fn a_count_outside_its_range_is_refused() {
        for (given, is) in [
            (json!(0), "0"),
            (json!(-3), "-3"),
            (json!(51), "51"),
            (json!(2.5), "2.5"),
            (json!("7"), "a string"),
        ] {
            assert_eq!(
                count(&json!({"limit": given}), "limit", 10, 50),
                Err(format!("`limit` is {is}: give a whole number from 1 to 50"))
            );
        }
        assert_eq!(
            count(&json!({"limit": 0}), "limit", 10, u32::MAX),
            Err(String::from(
                "`limit` is 0: give a whole number of at least 1"
            ))
        );
    }

    #[test]
    fn input_that_is_no_object_is_missing_every_field() {
        let error = text(&json!("just text"), "topic").unwrap_err();
        assert_eq!(error, "`topic` is missing: give it as a string");
    }
}
