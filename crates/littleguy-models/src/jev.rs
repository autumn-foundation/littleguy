//! The context gate over the Jev model of `TypeSafe` (ADR
//! `a-gate-picks-the-context`).
//!
//! Jev is a "System One" decision model. It takes a state and a set of
//! typed questions, and answers each one in a single pass. A Noul question
//! asks yes or no and answers the probability of yes. The gate sends the
//! message as the state and one Noul question for each ask, in one
//! request to the Jev endpoint. `TypeSafe` serves it at
//! `POST https://api.typesafe.ai/v1/systemone`, and `OpenRouter` serves the
//! same request and answer at `POST https://openrouter.ai/api/alpha/decisions`,
//! with the model `~typesafe/jev-latest`.
//!
//! arXiv 2612.10543 used Jev as the skill router: it restored skill
//! loading from 2 of 24 sessions to 23 of 24 on `SkillsBench`.

use std::time::Duration;

use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::gate::{Answers, Ask, Gate, Question, thousandths};
use serde_json::{Map, Value, json};

use crate::http;

/// How long one Jev request may take. The daemon bounds the wait again
/// with `[gate] timeout_ms`.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The id of the question for `ask` at position `at`. Jev answers under
/// the same id. The id never reaches the model.
#[must_use]
pub fn question_id(at: usize) -> String {
    format!("q{at}")
}

/// A gate that asks Jev.
pub struct JevGate {
    client: http::Http,
    endpoint: String,
    model: String,
    key: String,
}

impl std::fmt::Debug for JevGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JevGate")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("key", &"<set>")
            .finish_non_exhaustive()
    }
}

impl JevGate {
    /// A gate on `model` at the full endpoint `url`, such as
    /// `https://api.typesafe.ai/v1/systemone`, with the bearer token `key`.
    #[must_use]
    pub fn new(url: &str, model: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            client: http::Http::new(),
            endpoint: url.to_owned(),
            model: model.into(),
            key: key.into(),
        }
    }

    async fn call(
        &self,
        state: &str,
        asks: &[Ask],
        questions: &[Question],
    ) -> Result<Answers, AgentError> {
        if asks.is_empty() {
            return Ok(Answers {
                scores: Vec::new(),
                model: self.model.clone(),
            });
        }
        let request = self
            .client
            .post(&self.endpoint)?
            .timeout(REQUEST_TIMEOUT)
            .bearer_auth(&self.key)
            .json(&body(&self.model, state, asks, questions));
        // A question changes nothing, so a broken call goes once more.
        let response = self.client.send(request, true).await.map_err(|e| {
            AgentError::new(ErrorKind::Transport, format!("the Jev request failed: {e}"))
        })?;
        let status = response.status().as_u16();
        let text = http::read_body(response).await?;
        if !(200..300).contains(&status) {
            return Err(AgentError::new(
                http::error_kind(status),
                refusal(status, &text),
            ));
        }
        let value: Value = serde_json::from_str(&text).map_err(|e| {
            AgentError::new(
                ErrorKind::Decode,
                format!("the Jev answer is not JSON: {e}"),
            )
        })?;
        answers(&value, asks.len(), &self.model)
    }
}

/// The most characters of an error answer that an error quotes.
const DETAIL_CHARS: usize = 300;

/// The message of an answer with `status` and `body`. It quotes the start
/// of the body, so a 400 names its reason, with control characters
/// removed.
#[must_use]
pub fn refusal(status: u16, body: &str) -> String {
    let detail: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(DETAIL_CHARS)
        .collect();
    let detail = detail.trim();
    if detail.is_empty() {
        format!("Jev answered {status}")
    } else {
        format!("Jev answered {status}: {detail}")
    }
}

/// The request body: the message as the state, and one Noul question for
/// each ask.
#[must_use]
pub fn body(model: &str, state: &str, asks: &[Ask], questions: &[Question]) -> Value {
    let asked: Map<String, Value> = asks
        .iter()
        .enumerate()
        .map(|(at, ask)| {
            (
                question_id(at),
                json!({"type": "noul", "instructions": ask.text(questions)}),
            )
        })
        .collect();
    json!({"model": model, "state": state, "questions": asked})
}

/// The probability of each of `count` questions, in thousandths, and the
/// model that answered. `asked` names the model when the answer does not.
///
/// # Errors
///
/// Returns a `Decode` error when an answer is missing or is not a Noul.
pub fn answers(value: &Value, count: usize, asked: &str) -> Result<Answers, AgentError> {
    let decode = |why: String| AgentError::new(ErrorKind::Decode, why);
    let all = value
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| decode(String::from("the Jev answer has no answers")))?;
    let scores = (0..count)
        .map(|at| {
            let id = question_id(at);
            all.get(&id)
                .and_then(|answer| answer.get("noul"))
                .and_then(Value::as_f64)
                .map(thousandths)
                .ok_or_else(|| decode(format!("the Jev answer has no noul for {id}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .unwrap_or(asked)
        .to_owned();
    Ok(Answers { scores, model })
}

impl Gate for JevGate {
    fn name(&self) -> &'static str {
        "jev"
    }

    fn ask<'a>(
        &'a self,
        state: &'a str,
        asks: &'a [Ask],
        questions: &'a [Question],
    ) -> BoxFuture<'a, Result<Answers, AgentError>> {
        Box::pin(self.call(state, asks, questions))
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::gate::Kind;

    use super::*;

    #[test]
    fn a_refusal_names_its_reason() {
        let message = refusal(400, "{\"error\":{\"message\":\"unknown model\"}}\n");
        assert_eq!(
            message,
            "Jev answered 400: {\"error\":{\"message\":\"unknown model\"}}"
        );
        assert_eq!(refusal(502, "  \n"), "Jev answered 502");
    }

    fn questions() -> Vec<Question> {
        vec![Question {
            kind: Kind::Skill,
            name: String::from("surrogate"),
            about: String::from("Build a waveform surrogate."),
            group: None,
        }]
    }

    #[test]
    fn the_openrouter_answer_reads_the_same() {
        // `OpenRouter` adds an id, a confidence and a cost to the answer.
        let value = json!({
            "id": "gen-1",
            "model": "typesafe/jev-1.14",
            "answers": {
                "q0": {"type": "noul", "noul": 0.75, "confidence": 0.9},
            },
            "usage": {"input_tokens": 40, "output_tokens": 0, "cost": 0.0},
        });
        let answers = answers(&value, 1, "hi").unwrap();
        assert_eq!(answers.scores, [750]);
        assert_eq!(answers.model, "typesafe/jev-1.14");
    }

    #[test]
    fn the_body_asks_one_noul_per_ask() {
        let asks = [Ask::Need(Kind::Skill), Ask::Piece(0)];
        let body = body("jev-latest", "fit the waveforms", &asks, &questions());
        assert_eq!(body["model"], "jev-latest");
        assert_eq!(body["state"], "fit the waveforms");
        assert_eq!(body["questions"]["q0"]["type"], "noul");
        assert!(
            body["questions"]["q1"]["instructions"]
                .as_str()
                .unwrap()
                .contains("`surrogate`")
        );
        assert_eq!(body["questions"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn the_answers_come_back_in_order_with_the_real_model() {
        let value = json!({
            "model": "jev-1.14.0",
            "answers": {
                "q1": {"type": "noul", "noul": 0.98},
                "q0": {"type": "noul", "noul": 0.03},
            },
        });
        let answers = answers(&value, 2, "jev-latest").unwrap();
        assert_eq!(answers.scores, [30, 980]);
        assert_eq!(answers.model, "jev-1.14.0");
        let unnamed = json!({"answers": {"q0": {"noul": 1.0}}});
        assert_eq!(
            super::answers(&unnamed, 1, "jev-latest").unwrap().model,
            "jev-latest"
        );
    }

    #[test]
    fn a_missing_answer_is_a_decode_error() {
        let value = json!({"answers": {"q0": {"type": "choice"}}});
        let error = answers(&value, 1, "m").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Decode);
        assert_eq!(
            answers(&json!({}), 1, "m").unwrap_err().kind(),
            ErrorKind::Decode
        );
    }

    #[test]
    fn the_key_stays_out_of_the_debug_text() {
        let gate = JevGate::new(
            "https://api.typesafe.ai/v1/systemone",
            "jev-latest",
            "secret",
        );
        let text = format!("{gate:?}");
        assert!(!text.contains("secret"));
        assert!(text.contains("https://api.typesafe.ai/v1/systemone"));
        assert_eq!(gate.name(), "jev");
    }

    #[tokio::test]
    async fn no_ask_sends_no_request() {
        let gate = JevGate::new("http://127.0.0.1:9", "jev-latest", "k");
        let answers = gate.ask("hi", &[], &[]).await.unwrap();
        assert_eq!(answers.scores, Vec::<u16>::new());
    }
}
