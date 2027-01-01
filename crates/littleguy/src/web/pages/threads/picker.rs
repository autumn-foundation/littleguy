//! The model of a new thread, on the form that opens it (ADR
//! `a-new-thread-names-its-model`).
//!
//! The fields hide behind a fold, because most threads run on the model of
//! the main chat. The daemon checks the choice, so the form offers each
//! provider and shows the reason of a refusal.

use std::collections::BTreeSet;

use littleguy_core::thread_model::{MAX_NAME_BYTES, ThreadModel};
use littleguy_core::{ModelProvider, ModelReasoning};
use serde::de::{DeserializeOwned, Error, IntoDeserializer};
use serde::{Deserialize, Deserializer};

use super::{Markup, SubthreadEntry, html};

/// The model fields of the form. An empty one names nothing.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Pick {
    #[serde(deserialize_with = "filled")]
    provider: Option<ModelProvider>,
    #[serde(deserialize_with = "filled")]
    name: Option<String>,
    #[serde(deserialize_with = "filled")]
    reasoning: Option<ModelReasoning>,
}

/// A form field that a person can leave empty.
fn filled<'de, D: Deserializer<'de>, T: DeserializeOwned>(field: D) -> Result<Option<T>, D::Error> {
    let text = String::deserialize(field)?;
    match text.trim() {
        "" => Ok(None),
        word => T::deserialize(word.into_deserializer())
            .map(Some)
            .map_err(|why: serde::de::value::Error| D::Error::custom(why)),
    }
}

impl Pick {
    /// The model that the fields name, or `None` for the one of the main
    /// chat.
    pub fn choice(&self) -> Option<ThreadModel> {
        let choice = ThreadModel {
            provider: self.provider,
            name: self.name.clone(),
            reasoning: self.reasoning,
        };
        (choice != ThreadModel::default()).then_some(choice)
    }

    /// The fields behind their fold, which is open when one is filled. The
    /// name suggests the models of the threads `entries`.
    pub fn fields(&self, entries: &[SubthreadEntry]) -> Markup {
        let provider = self.provider.map(ModelProvider::word);
        let reasoning = self.reasoning.map(ModelReasoning::word);
        html! {
            details open[self.choice().is_some()] {
                summary { "Pick a model" }
                label {
                    "Provider"
                    (words("provider", "As the main chat", &ModelProvider::ALL.map(ModelProvider::word), provider))
                }
                label {
                    "Model"
                    input type="text" name="name" value=[&self.name] maxlength=(MAX_NAME_BYTES)
                        placeholder="Default" list="thread-models" autocomplete="off"
                        autocapitalize="none" spellcheck="false";
                }
                datalist #thread-models {
                    @for name in names(entries) { option value=(name) {} }
                }
                label {
                    "Reasoning"
                    (words("reasoning", "Default", &ModelReasoning::ALL.map(ModelReasoning::word), reasoning))
                }
            }
        }
    }
}

/// A list of `words` for the field `field`, with `picked` chosen. `empty`
/// names nothing.
fn words(field: &str, empty: &str, words: &[&str], picked: Option<&str>) -> Markup {
    html! {
        select name=(field) {
            option value="" { (empty) }
            @for word in words {
                option value=(word) selected[picked == Some(word)] { (word) }
            }
        }
    }
}

/// The model names of the threads `entries`, each one once.
fn names(entries: &[SubthreadEntry]) -> BTreeSet<&str> {
    entries
        .iter()
        .filter_map(|entry| entry.model.as_ref()?.name.as_deref())
        .collect()
}
