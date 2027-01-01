//! The model of one side thread (ADR `a-thread-picks-its-model`).
//!
//! A thread runs on the model of the main chat, unless its open names
//! another one: a provider, a model name and a reasoning effort.
//!
//! The kernel [`route`] picks where the calls of such a thread go. On a
//! fleet, the key variables hold a token of the relay, not a real key. So a
//! thread on another provider than the main chat must never send that token
//! to the provider itself.
//!
//! The kernel [`from_main`] says when the main chat fills the parts that a
//! choice does not name. A thread keeps the filled choice, so a later change
//! of `[model]` moves no thread (ADR `a-new-thread-names-its-model`).
//!
//! `formal/verus/src/thread_model.rs` proves both. The bodies between the
//! mirror markers match the proofs. `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

use crate::{ModelProvider, ModelReasoning};

/// The longest model name, in bytes.
pub const MAX_NAME_BYTES: usize = 200;

/// The model that a thread asks for. A part that is `None` is the one of
/// the main chat, or the default of a provider or a model that is not the
/// one of the main chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadModel {
    /// The provider, as in `[model] provider`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ModelProvider>,
    /// The model name, as in `[model] name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// How hard it thinks, as in `[model] reasoning`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoning>,
}

/// Why a model name is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a model name has 1 to {MAX_NAME_BYTES} bytes, and no space or control character")]
pub struct BadModelName;

impl ThreadModel {
    /// This choice with a clean name, or `None` when it names nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is empty, too long, or holds a space
    /// or a control character.
    pub fn checked(self) -> Result<Option<Self>, BadModelName> {
        let name = self.name.map(|name| name.trim().to_owned());
        if let Some(name) = &name
            && (name.is_empty()
                || name.len() > MAX_NAME_BYTES
                || name.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return Err(BadModelName);
        }
        let choice = Self { name, ..self };
        Ok((choice != Self::default()).then_some(choice))
    }

    /// The parts that it names, as one line in the words of the config, such
    /// as `claude claude-opus-5-5 high`.
    #[must_use]
    pub fn line(&self) -> String {
        let parts = [
            self.provider.map(ModelProvider::word),
            self.name.as_deref(),
            self.reasoning.map(ModelReasoning::word),
        ];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
    }
}

/// Where the calls of a thread go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The route of the main chat.
    Main,
    /// The relay, at the name of the provider.
    Relay,
    /// The provider itself.
    Own,
    /// Nowhere: the main chat goes through a relay, and no relay is known
    /// for this provider.
    Refused,
}

/// The route of a thread. `same` says that it is on the provider of the
/// main chat, `relay` that a relay for each provider is set, and `routed`
/// that the calls of the main chat do not go to the provider itself.
#[must_use]
pub const fn route(same: bool, relay: bool, routed: bool) -> Route {
    // mirror-begin route
    if same {
        Route::Main
    } else if relay {
        Route::Relay
    } else if routed {
        Route::Refused
    } else {
        Route::Own
    }
    // mirror-end route
}

/// Whether the name and the effort of the main chat fill those that a choice
/// does not name. `same` says that the choice is on the provider of the main
/// chat, and `named` that it names a model.
///
/// They fit the model of the main chat only.
#[must_use]
pub const fn from_main(same: bool, named: bool) -> bool {
    // mirror-begin from_main
    same && !named
    // mirror-end from_main
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_of_a_relay_never_goes_to_a_provider() {
        for routed in [false, true] {
            assert_eq!(route(true, false, routed), Route::Main);
            assert_eq!(route(true, true, routed), Route::Main);
            assert_eq!(route(false, true, routed), Route::Relay);
        }
        assert_eq!(route(false, false, true), Route::Refused);
        assert_eq!(route(false, false, false), Route::Own);
    }

    #[test]
    fn a_choice_that_names_nothing_is_none() {
        assert_eq!(ThreadModel::default().checked(), Ok(None));
        let named = |name: &str| ThreadModel {
            name: Some(String::from(name)),
            ..ThreadModel::default()
        };
        assert_eq!(named(" a/b ").checked(), Ok(Some(named("a/b"))));
        for bad in ["", "  ", "a b", "a\nb", &"x".repeat(MAX_NAME_BYTES + 1)] {
            assert_eq!(named(bad).checked(), Err(BadModelName), "{bad:?}");
        }
    }

    #[test]
    fn the_main_chat_fills_a_choice_only_on_its_own_model() {
        assert!(from_main(true, false));
        assert!(!from_main(true, true));
        assert!(!from_main(false, false));
        assert!(!from_main(false, true));
    }

    /// The words are those that the config reads, so a person can copy them.
    #[test]
    fn each_word_is_the_one_of_the_config() {
        for provider in ModelProvider::ALL {
            let wire = serde_json::to_value(provider).unwrap();
            assert_eq!(wire, provider.word());
        }
        for reasoning in ModelReasoning::ALL {
            let wire = serde_json::to_value(reasoning).unwrap();
            assert_eq!(wire, reasoning.word());
        }
    }

    #[test]
    fn a_line_holds_the_parts_that_a_choice_names() {
        let mut choice = ThreadModel {
            provider: Some(ModelProvider::Claude),
            name: Some(String::from("claude-opus-5-5")),
            reasoning: Some(ModelReasoning::High),
        };
        assert_eq!(choice.line(), "claude claude-opus-5-5 high");
        choice.name = None;
        assert_eq!(choice.line(), "claude high");
    }

    /// The stores keep this text and zerg sends it, so its form stays.
    #[test]
    fn the_wire_form_uses_the_words_of_the_config() {
        let choice = ThreadModel {
            provider: Some(ModelProvider::ChatgptPlan),
            name: Some(String::from("gpt-x")),
            reasoning: Some(ModelReasoning::XHigh),
        };
        let wire = r#"{"provider":"chatgpt-plan","name":"gpt-x","reasoning":"xhigh"}"#;
        assert_eq!(serde_json::to_string(&choice).unwrap(), wire);
        assert_eq!(serde_json::from_str::<ThreadModel>(wire).unwrap(), choice);
        assert_eq!(
            serde_json::from_str::<ThreadModel>("{}").unwrap(),
            ThreadModel::default()
        );
    }
}
