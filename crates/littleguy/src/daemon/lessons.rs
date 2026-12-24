//! The owner's side of the evals of a lesson draft of zerg (ADR
//! `lessons-prove-their-gain`).
//!
//! zerg keeps lessons per upstream MCP server, and its gateway hands them
//! to an agent (zerg ADR `upstreams-keep-their-lessons`). A lesson draft
//! proves its gain as a skill draft does. zerg sends the eval cases and
//! two opaque `_meta` maps through the owner hook. The skill eval task
//! runs the trials, and zerg reads the verdict here.
//!
//! The module comes with the `skills` feature, as the eval task does.

use std::collections::BTreeMap;

use anyhow::Result;
use littleguy_core::mcp_meta::McpMeta;
use littleguy_core::skill_gate::EvalCase;
use littleguy_stores::SqliteStores;
use littleguy_stores::skill_evals::{NewLessonRun, TrialMeta};

use super::Daemon;
use crate::protocol::{Request, Response};

/// The most bytes of a lesson key, as zerg names a draft.
const MAX_KEY_BYTES: usize = 64;

/// A lesson run to queue, as the owner sent it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Asked<'a> {
    pub(super) lesson: &'a str,
    pub(super) null_hypothesis: &'a str,
    pub(super) evals: &'a [EvalCase],
    pub(super) with_meta: &'a BTreeMap<String, String>,
    pub(super) without_meta: &'a BTreeMap<String, String>,
    pub(super) reason: &'a str,
}

/// Why `key` names no lesson draft of zerg, or `None`: it holds 1 to
/// [`MAX_KEY_BYTES`] bytes, each of `a-z`, `0-9` or `-`.
#[must_use]
pub(super) fn key_refusal(key: &str) -> Option<String> {
    let fits = (1..=MAX_KEY_BYTES).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    (!fits)
        .then(|| format!("a lesson key holds 1 to {MAX_KEY_BYTES} bytes of `a-z`, `0-9` and `-`"))
}

/// Why `asked` does not make a lesson run, or `None`. The cases follow the
/// rules of `propose_skill`. Each meta field follows the rules of
/// `lg run --mcp-meta`. Two arms that carry the same fields measure
/// nothing, so they are refused too.
#[must_use]
pub(super) fn refusal(asked: &Asked<'_>) -> Option<String> {
    if let Some(reason) = key_refusal(asked.lesson) {
        return Some(reason);
    }
    if let Some(reason) = littleguy_core::skill_gate::refusal(asked.null_hypothesis, asked.evals) {
        return Some(reason);
    }
    for (arm, fields) in [
        ("with_meta", asked.with_meta),
        ("without_meta", asked.without_meta),
    ] {
        if let Err(error) = McpMeta::new(fields.clone()) {
            return Some(format!("`{arm}`: {error}"));
        }
    }
    (asked.with_meta == asked.without_meta).then(|| {
        String::from(
            "`with_meta` and `without_meta` are the same, so the gateway cannot tell the arms apart",
        )
    })
}

/// Queues the lesson run of `asked` in `stores`, or answers why not.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn queue(
    stores: &SqliteStores,
    asked: &Asked<'_>,
    now_ms: i64,
) -> Result<Option<String>> {
    if let Some(reason) = refusal(asked) {
        return Ok(Some(reason));
    }
    let evals = serde_json::to_string(asked.evals)?;
    let meta = TrialMeta {
        null_hypothesis: asked.null_hypothesis.trim().to_owned(),
        with: asked.with_meta.clone(),
        without: asked.without_meta.clone(),
    };
    let reason = asked.reason.trim();
    let run = stores.queue_lesson_run(
        NewLessonRun {
            key: asked.lesson,
            reason: if reason.is_empty() { "owner" } else { reason },
            evals: &evals,
            meta: &meta,
        },
        now_ms,
    )?;
    tracing::info!(
        run,
        lesson = asked.lesson,
        "the owner queued the evals of a lesson"
    );
    Ok(None)
}

/// The answer with the runs of the lesson `key`.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn runs_of(stores: &SqliteStores, key: &str) -> Result<Response> {
    let mut runs = Vec::new();
    for run in stores.lesson_runs(key)? {
        let trials = stores.eval_run_trials(run.id)?;
        runs.push(super::skills::eval_run_entry(run, &trials));
    }
    Ok(Response::LessonEvals { runs })
}

impl Daemon {
    /// Handles one lesson eval request of the owner.
    pub(super) fn lessons_request(&self, request: Request) -> Result<Response> {
        let refused = |message: String| Ok(Response::Error { message });
        let Some(stores) = self.kit.stores.as_deref() else {
            return refused(String::from("the evals need the memory store"));
        };
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match request {
            Request::RunLessonEvals {
                lesson,
                null_hypothesis,
                evals,
                with_meta,
                without_meta,
                reason,
            } => {
                let asked = Asked {
                    lesson: &lesson,
                    null_hypothesis: &null_hypothesis,
                    evals: &evals,
                    with_meta: &with_meta,
                    without_meta: &without_meta,
                    reason: &reason,
                };
                if let Some(reason) = queue(stores, &asked, now_ms)? {
                    return refused(reason);
                }
                runs_of(stores, &lesson)
            }
            Request::LessonEvals { lesson } => {
                if let Some(reason) = key_refusal(&lesson) {
                    return refused(reason);
                }
                runs_of(stores, &lesson)
            }
            Request::CancelLessonEvals { lesson } => {
                if let Some(reason) = key_refusal(&lesson) {
                    return refused(reason);
                }
                let ended = stores.cancel_lesson_runs(&lesson, now_ms)?;
                tracing::info!(lesson, ended, "the owner cancelled the evals of a lesson");
                runs_of(stores, &lesson)
            }
            _ => refused(String::from("not a lesson request")),
        }
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::skill_gate::Check;

    use super::*;

    fn case(checks: Vec<Check>) -> EvalCase {
        EvalCase {
            task: String::from("Place a part."),
            checks,
            differs: None,
        }
    }

    fn arm(value: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(String::from("zerg.dev/arm"), value.to_owned())])
    }

    #[test]
    fn a_lesson_key_is_short_lowercase_and_plain() {
        assert_eq!(key_refusal("register-libraries-first-2"), None);
        assert_eq!(key_refusal(&"a".repeat(64)), None);
        for bad in ["", "Upper", "a_b", "a b", "lesson:x", "é"] {
            assert!(key_refusal(bad).is_some(), "{bad:?}");
        }
        assert!(key_refusal(&"a".repeat(65)).is_some());
    }

    #[test]
    fn a_bad_lesson_run_is_refused() {
        let cases = [case(vec![Check::Contains(String::from("placed"))])];
        let impossible = [case(vec![
            Check::Contains(String::from("placed it")),
            Check::Absent(String::from("placed")),
        ])];
        let (with, without, empty) = (arm("w"), arm("o"), BTreeMap::new());
        let control = arm("a\u{1b}b");
        let trace = BTreeMap::from([(String::from("traceparent"), String::from("00-x"))]);
        let good = Asked {
            lesson: "l",
            null_hypothesis: "I placed parts first.",
            evals: &cases,
            with_meta: &with,
            without_meta: &without,
            reason: "",
        };
        assert_eq!(refusal(&good), None);
        assert_eq!(
            refusal(&Asked {
                without_meta: &empty,
                ..good
            }),
            None,
            "an arm with no marker is a fine arm"
        );
        for (asked, says) in [
            (
                Asked {
                    lesson: "Bad",
                    ..good
                },
                "lesson key",
            ),
            (
                Asked {
                    null_hypothesis: " ",
                    ..good
                },
                "null_hypothesis",
            ),
            (Asked { evals: &[], ..good }, "evals"),
            (
                Asked {
                    evals: &impossible,
                    ..good
                },
                "no answer passes both",
            ),
            (
                Asked {
                    with_meta: &control,
                    ..good
                },
                "control character",
            ),
            (
                Asked {
                    without_meta: &trace,
                    ..good
                },
                "trace context",
            ),
            (
                Asked {
                    without_meta: &with,
                    ..good
                },
                "the same",
            ),
        ] {
            let reason = refusal(&asked).unwrap_or_default();
            assert!(reason.contains(says), "{reason:?} should say {says:?}");
        }
    }
}
