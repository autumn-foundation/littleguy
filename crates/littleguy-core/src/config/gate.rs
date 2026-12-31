//! The `[gate]` section: the context gate (ADR `a-gate-picks-the-context`).
//!
//! With the section, the daemon asks a gate before each message op which
//! skills and catalog tools fit the message. It names the ones that pass
//! in one line at the head of the message. On a tick, it asks about the work
//! that the tick reads from its plans (ADR `a-tick-asks-the-gate-too`).
//! Without the section, no gate runs.

use schemars::JsonSchema;
use serde::Deserialize;

use super::ConfigError;
use crate::gate::{Kind, SURE};

/// The default endpoint of the `jev` gate. `OpenRouter` serves the same
/// request at `https://openrouter.ai/api/alpha/decisions`.
pub const DEFAULT_JEV_URL: &str = "https://api.typesafe.ai/v1/systemone";

/// The default model of the `jev` gate.
pub const DEFAULT_JEV_MODEL: &str = "jev-latest";

/// The `OpenRouter` id of the newest Jev. `OpenRouter` names an alias
/// with a leading `~`, so it refuses `typesafe/jev-latest` and the bare
/// `TypeSafe` name `jev-latest`.
pub const OPENROUTER_JEV_LATEST: &str = "~typesafe/jev-latest";

/// The model id to send to `url` for the configured `model`.
///
/// The default model is the `TypeSafe` name. Through `OpenRouter`, that
/// name, and the id without its `~`, become [`OPENROUTER_JEV_LATEST`].
/// Every other id goes as written.
#[must_use]
pub fn jev_model_for(url: &str, model: &str) -> String {
    let openrouter = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', ':'])
        .next()
        .is_some_and(|host| host.eq_ignore_ascii_case("openrouter.ai"));
    if openrouter && matches!(model, DEFAULT_JEV_MODEL | "typesafe/jev-latest") {
        OPENROUTER_JEV_LATEST.to_owned()
    } else {
        model.to_owned()
    }
}

/// The default house key of the `jev` gate.
pub const DEFAULT_JEV_KEY_ENV: &str = "TYPESAFE_API_KEY";

/// The default threshold, in thousandths: one half, as in the paper.
pub const DEFAULT_THRESHOLD: u16 = 500;

/// The default count of pieces of each kind: four, as in the paper.
pub const DEFAULT_MAX: usize = 4;

/// The most pieces of each kind that a line may name.
pub const MAX_MAX: usize = 16;

/// The default time that the daemon waits for a gate, in milliseconds.
/// Jev answers in 70 to 500 milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 2_000;

/// The longest time that the daemon waits for a gate, in milliseconds. The
/// message waits while the gate runs.
pub const MAX_TIMEOUT_MS: u64 = 30_000;

/// Which gate answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateBackend {
    /// The Jev decision model of `TypeSafe`: one Noul question for each
    /// piece, in one request.
    Jev {
        /// The base URL of the API.
        url: String,
        /// The model name.
        model: String,
        /// The house key that holds the bearer token.
        key_env: String,
    },
    /// The word gate: no network and no model
    /// (`littleguy_core::gate::WordsGate`).
    Words,
}

/// The context gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateConfig {
    /// Which gate answers.
    pub backend: GateBackend,
    /// The kinds of pieces that the gate picks from.
    pub kinds: Vec<Kind>,
    /// The probability that a piece needs, in thousandths.
    pub threshold: u16,
    /// The most pieces of each kind in the line.
    pub max: usize,
    /// The pieces of each kind that the line names even when none passes.
    /// The paper names the two best. The default names none, because a
    /// message to an assistant often needs no skill.
    pub at_least: usize,
    /// How long the daemon waits for the gate.
    pub timeout: std::time::Duration,
}

impl GateConfig {
    /// Whether the gate picks pieces of `kind`.
    #[must_use]
    pub fn picks(&self, kind: Kind) -> bool {
        self.kinds.contains(&kind)
    }
}

/// The name of a gate backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawBackend {
    /// The Jev decision model of `TypeSafe`, over the network.
    Jev,
    /// Shared words only. No key and no network.
    Words,
}

/// The name of a kind of piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawKind {
    /// The skills in the skills folder.
    Skills,
    /// The tools that are not always loaded (the tool catalog).
    Tools,
    /// The hits of `recall`: the gate drops each hit that does not fit
    /// the query (ADR `recall-drops-what-does-not-fit`).
    Recall,
}

/// The context gate. Before the agent answers a message, a fast decision
/// model picks the few skills and tools that fit it, and a short note at
/// the top of the message suggests them to the agent. On a heartbeat, it
/// does the same for each goal, idea or wake that the agent works on.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawGate {
    /// Which model decides what fits each message. `jev` asks the Jev
    /// model of `TypeSafe` over the network. `words` only matches shared
    /// words, needs no key and works offline, but misses more. The default
    /// is `jev`.
    backend: Option<RawBackend>,
    /// Where to send the Jev request. The default is `TypeSafe`,
    /// `https://api.typesafe.ai/v1/systemone`. To go through `OpenRouter`
    /// instead, use `https://openrouter.ai/api/alpha/decisions`, with the
    /// key `OPENROUTER_API_KEY`. The model then becomes
    /// `~typesafe/jev-latest` unless you name another.
    url: Option<String>,
    /// Which Jev model to ask. The default is `jev-latest`.
    model: Option<String>,
    /// The name of the saved key that pays for Jev. The default is
    /// `TYPESAFE_API_KEY`.
    key_env: Option<String>,
    /// What the gate picks for each message: `skills`, `tools` or `recall`.
    /// The default is `skills` and `tools`. With `recall`, the `recall`
    /// tool drops each hit that does not fit its query.
    kinds: Option<Vec<RawKind>>,
    /// How sure the gate must be that a skill or tool fits the message
    /// before it suggests it, from 0 (always) to 1 (only when certain).
    /// The default is 0.5.
    #[schemars(range(min = 0.0, max = 1.0))]
    threshold: Option<f64>,
    /// The most skills, and the most tools, that one message can suggest,
    /// from 1 to 16. The default is 4.
    #[schemars(range(min = 1, max = MAX_MAX))]
    max: Option<usize>,
    /// Always suggest at least this many of the best-scoring skills, and
    /// of tools, even when none clears the threshold. The default, 0,
    /// suggests only the ones that clear it. It must not pass `max`.
    #[schemars(range(max = MAX_MAX))]
    at_least: Option<usize>,
    /// How long a message waits for the gate, in milliseconds, up to
    /// 30000. The default is 2000. When the gate is late, the message
    /// goes on with no suggestions.
    #[schemars(range(min = 1, max = MAX_TIMEOUT_MS))]
    timeout_ms: Option<u64>,
}

/// Checks the `[gate]` section.
pub(super) fn gate(raw: RawGate) -> Result<GateConfig, ConfigError> {
    let bad = |why: &str| ConfigError::Gate(why.to_owned());
    let backend = match raw.backend.unwrap_or(RawBackend::Jev) {
        RawBackend::Words => {
            if raw.url.is_some() || raw.model.is_some() || raw.key_env.is_some() {
                return Err(bad("url, model and key_env are for the jev backend only"));
            }
            GateBackend::Words
        }
        RawBackend::Jev => {
            let url = raw
                .url
                .as_deref()
                .unwrap_or(DEFAULT_JEV_URL)
                .trim()
                .trim_end_matches('/')
                .to_owned();
            if !super::safe_mcp_url(&url) {
                return Err(bad("url must be https, or http to localhost"));
            }
            let model = raw
                .model
                .as_deref()
                .unwrap_or(DEFAULT_JEV_MODEL)
                .trim()
                .to_owned();
            if model.is_empty() {
                return Err(bad("model must not be empty"));
            }
            let model = jev_model_for(&url, &model);
            let key_env = raw
                .key_env
                .unwrap_or_else(|| DEFAULT_JEV_KEY_ENV.to_owned());
            if !crate::house_keys::is_sealable(&key_env) {
                return Err(bad(
                    "key_env must be a variable name such as TYPESAFE_API_KEY",
                ));
            }
            GateBackend::Jev {
                url,
                model,
                key_env,
            }
        }
    };
    let kinds = match raw.kinds {
        None => vec![Kind::Skill, Kind::Tool],
        Some(kinds) if kinds.is_empty() => {
            return Err(bad("kinds must name skills, tools, recall or some of them"));
        }
        Some(kinds) => {
            let mut out: Vec<Kind> = kinds
                .into_iter()
                .map(|kind| match kind {
                    RawKind::Skills => Kind::Skill,
                    RawKind::Tools => Kind::Tool,
                    RawKind::Recall => Kind::Recall,
                })
                .collect();
            out.sort_unstable();
            out.dedup();
            out
        }
    };
    let threshold = match raw.threshold {
        None => DEFAULT_THRESHOLD,
        Some(p) if (0.0..=1.0).contains(&p) => crate::gate::thousandths(p),
        Some(_) => return Err(bad("threshold must be from 0 to 1")),
    };
    let max = raw.max.unwrap_or(DEFAULT_MAX);
    if !(1..=MAX_MAX).contains(&max) {
        return Err(bad("max must be from 1 to 16"));
    }
    let at_least = raw.at_least.unwrap_or(0);
    if at_least > max {
        return Err(bad("at_least must not pass max"));
    }
    let timeout_ms = raw.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    if !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(bad("timeout_ms must be from 1 to 30000"));
    }
    debug_assert!(threshold <= SURE);
    Ok(GateConfig {
        backend,
        kinds,
        threshold,
        max,
        at_least,
        timeout: std::time::Duration::from_millis(timeout_ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<GateConfig, ConfigError> {
        gate(toml::from_str(text).map_err(|e| ConfigError::Gate(e.to_string()))?)
    }

    #[test]
    fn openrouter_gets_the_alias_of_the_newest_jev() {
        let router = "https://openrouter.ai/api/alpha/decisions";
        for model in [DEFAULT_JEV_MODEL, "typesafe/jev-latest"] {
            assert_eq!(jev_model_for(router, model), OPENROUTER_JEV_LATEST);
        }
        assert_eq!(
            jev_model_for(router, "typesafe/jev-1.14"),
            "typesafe/jev-1.14"
        );
        assert_eq!(
            jev_model_for(DEFAULT_JEV_URL, DEFAULT_JEV_MODEL),
            DEFAULT_JEV_MODEL
        );
        assert_eq!(
            jev_model_for("https://notopenrouter.ai/x", DEFAULT_JEV_MODEL),
            DEFAULT_JEV_MODEL
        );
    }

    #[test]
    fn an_empty_section_is_jev_with_the_paper_defaults() {
        let config = parse("").unwrap();
        assert_eq!(
            config.backend,
            GateBackend::Jev {
                url: DEFAULT_JEV_URL.to_owned(),
                model: DEFAULT_JEV_MODEL.to_owned(),
                key_env: DEFAULT_JEV_KEY_ENV.to_owned(),
            }
        );
        assert_eq!(config.kinds, [Kind::Skill, Kind::Tool]);
        assert_eq!(config.threshold, 500);
        assert_eq!(config.max, 4);
        assert_eq!(config.at_least, 0);
        assert_eq!(config.timeout.as_millis(), 2_000);
        assert!(config.picks(Kind::Tool));
    }

    #[test]
    fn each_key_takes_its_value() {
        let config = parse(
            "backend = \"jev\"\nurl = \"https://jev.example/\"\nmodel = \"jev-1\"\n\
             key_env = \"JEV_KEY\"\nkinds = [\"skills\", \"skills\"]\nthreshold = 0.7\n\
             max = 2\nat_least = 2\ntimeout_ms = 500",
        )
        .unwrap();
        assert_eq!(
            config.backend,
            GateBackend::Jev {
                url: "https://jev.example".to_owned(),
                model: "jev-1".to_owned(),
                key_env: "JEV_KEY".to_owned(),
            }
        );
        assert_eq!(config.kinds, [Kind::Skill]);
        assert!(!config.picks(Kind::Tool));
        assert_eq!((config.threshold, config.max, config.at_least), (700, 2, 2));
        assert_eq!(
            parse("backend = \"words\"").unwrap().backend,
            GateBackend::Words
        );
    }

    /// ADR `recall-drops-what-does-not-fit`: `recall` is a kind of its own,
    /// off by default.
    #[test]
    fn recall_is_a_kind_that_the_owner_turns_on() {
        assert!(!parse("").unwrap().picks(Kind::Recall));
        let config = parse("kinds = [\"recall\", \"skills\"]").unwrap();
        assert_eq!(config.kinds, [Kind::Skill, Kind::Recall]);
        assert!(config.picks(Kind::Recall));
        assert!(!config.picks(Kind::Tool));
    }

    #[test]
    fn a_bad_value_names_its_key() {
        for (text, key) in [
            ("backend = \"words\"\nmodel = \"x\"", "jev backend only"),
            ("url = \"http://example.com\"", "url"),
            ("model = \" \"", "model"),
            ("key_env = \"lower\"", "key_env"),
            ("kinds = []", "kinds"),
            ("threshold = 1.5", "threshold"),
            ("max = 0", "max"),
            ("max = 17", "max"),
            ("max = 2\nat_least = 3", "at_least"),
            ("timeout_ms = 0", "timeout_ms"),
            ("timeout_ms = 30001", "timeout_ms"),
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains(key), "{text}: {error}");
        }
        assert!(parse("other = 1").is_err());
    }
}
