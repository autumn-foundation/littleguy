//! The models that a side thread can pick (ADR `a-thread-picks-its-model`).
//!
//! `lg serve` builds the model of the main chat once. A thread that names
//! another one gets it here, from the same flags and the same keys.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use autumn_harvest_agent::{AgentModel, BoxFuture};
use littleguy_core::thread_model::{Route, ThreadModel, from_main, route};

use crate::subthreads::Models;
use crate::window::Window;
use crate::{ModelChoice, ServeArgs, build_model, house_keys, model_window, provider_word};

/// Builds the model of a thread from the flags of the main chat.
#[derive(Debug)]
pub struct Maker {
    /// The flags of the main chat, with its `[model]` section in them.
    pub args: ServeArgs,
    /// The database of the main chat.
    pub db: PathBuf,
    /// The model keys.
    pub keys: Arc<house_keys::HouseKeys>,
}

impl Models for Maker {
    fn build(&self, choice: &ThreadModel) -> Result<Arc<dyn AgentModel>> {
        let args = args_for(&self.args, choice)?;
        if let Some(why) = crate::refused_reasoning(args.model, args.reasoning) {
            bail!("model.reasoning {why}");
        }
        let needs_name = (cfg!(feature = "openai")
            && matches!(args.model, ModelChoice::OpenAi | ModelChoice::OpenRouter))
            || (cfg!(feature = "chatgpt-plan") && matches!(args.model, ModelChoice::ChatgptPlan));
        if needs_name && args.model_name.is_none() {
            bail!(
                "provider {} needs a model name: set model.name in the thread request",
                provider_word(args.model)
            );
        }
        build_model(&args, &self.db, |var| self.keys.get(var))
    }

    fn filled(&self, choice: &ThreadModel) -> Result<ThreadModel> {
        Ok(filled(&args_for(&self.args, choice)?))
    }

    fn window<'a>(&'a self, choice: &'a ThreadModel) -> BoxFuture<'a, Option<Window>> {
        Box::pin(async move {
            let args = args_for(&self.args, choice).ok()?;
            model_window(&args, &self.db, &|var| self.keys.get(var)).await
        })
    }
}

/// The choice that names each part of `args`, the flags of a thread. No later
/// change of `[model]` moves it (ADR `a-new-thread-names-its-model`).
fn filled(args: &ServeArgs) -> ThreadModel {
    ThreadModel {
        provider: Some(args.model.into()),
        name: args
            .model_name
            .clone()
            .or_else(|| default_name(args.model).map(str::to_owned)),
        reasoning: args.reasoning.map(Into::into),
    }
}

/// The model of `provider` when no one names one.
const fn default_name(provider: ModelChoice) -> Option<&'static str> {
    match provider {
        #[cfg(feature = "claude")]
        ModelChoice::Claude => Some(littleguy_models::claude::DEFAULT_MODEL),
        _ => None,
    }
}

/// The flags of a thread that asked for `choice`, beside a main chat with
/// `main`.
///
/// Another provider or another model starts from its own defaults: the
/// name and the effort of the main chat fit the model of the main chat.
///
/// # Errors
///
/// Returns an error when the main chat calls a relay, and the flags name no
/// relay for the provider of the thread. The key variables of a fleet hold
/// a token of that relay, which must not go to a provider.
fn args_for(main: &ServeArgs, choice: &ThreadModel) -> Result<ServeArgs> {
    let provider = choice.provider.map_or(main.model, ModelChoice::from);
    let same = provider == main.model;
    let mut args = main.clone();
    args.model = provider;
    if !from_main(same, choice.name.is_some()) {
        args.model_name.clone_from(&choice.name);
        args.reasoning = None;
    }
    if let Some(reasoning) = choice.reasoning {
        args.reasoning = Some(reasoning.into());
    }
    // A thread runs no tick.
    #[cfg(feature = "tick-model")]
    {
        args.tick_model_name = None;
        args.tick_reasoning = None;
    }
    // The offline model calls no one.
    if provider == ModelChoice::Offline {
        return Ok(args);
    }
    let routed = main.base_url.is_some() || main.claude_endpoint.is_some();
    let word = provider_word(provider);
    match route(same, main.model_relay.is_some(), routed) {
        Route::Main => {}
        Route::Own => {
            args.base_url = None;
            args.claude_endpoint = None;
        }
        Route::Relay => {
            let relay = main.model_relay.as_deref().unwrap_or_default();
            let base = format!("{}/{word}/v1", relay.trim_end_matches('/'));
            args.claude_endpoint = Some(format!("{base}/messages"));
            args.base_url = Some(base);
        }
        Route::Refused => bail!(
            "the model calls of this lg go through a relay for provider {} only. Set \
             LG_MODEL_RELAY to a relay that serves {word} too",
            provider_word(main.model)
        ),
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use littleguy_core::{ModelProvider, ModelReasoning};

    use super::*;
    use crate::{ReasoningChoice, tests::serve_args};

    fn choice(provider: Option<ModelProvider>, name: Option<&str>) -> ThreadModel {
        ThreadModel {
            provider,
            name: name.map(str::to_owned),
            reasoning: None,
        }
    }

    fn main_chat(more: &[&str]) -> ServeArgs {
        let mut words = vec![
            "lg",
            "serve",
            "--model",
            "openrouter",
            "--model-name",
            "a/b",
        ];
        words.extend(["--reasoning", "low"]);
        words.extend(more);
        serve_args(&words)
    }

    #[test]
    fn a_choice_changes_only_what_it_names() {
        let main = main_chat(&["--base-url", "http://r/v1"]);
        let harder = ThreadModel {
            reasoning: Some(ModelReasoning::High),
            ..ThreadModel::default()
        };
        let args = args_for(&main, &harder).unwrap();
        assert_eq!(args.model_name.as_deref(), Some("a/b"));
        assert_eq!(args.reasoning, Some(ReasoningChoice::High));
        assert_eq!(args.base_url.as_deref(), Some("http://r/v1"));
        // The effort of the main chat fits the model of the main chat.
        let named = args_for(&main, &choice(None, Some("c/d"))).unwrap();
        assert_eq!(named.model, ModelChoice::OpenRouter);
        assert_eq!(named.model_name.as_deref(), Some("c/d"));
        assert_eq!(named.reasoning, None);
        assert_eq!(named.base_url.as_deref(), Some("http://r/v1"));
        let same = args_for(&main, &choice(Some(ModelProvider::OpenRouter), None)).unwrap();
        assert_eq!(same.model_name.as_deref(), Some("a/b"));
        assert_eq!(same.reasoning, Some(ReasoningChoice::Low));
    }

    /// Issue 811: a thread with a filled choice runs on it beside each later
    /// main chat.
    #[test]
    fn a_filled_choice_stays_when_the_main_chat_moves() {
        let mains = [
            main_chat(&[]),
            serve_args(&["lg", "serve", "--model", "claude"]),
            serve_args(&["lg", "serve", "--model", "openai", "--model-name", "gpt-x"]),
            serve_args(&["lg", "serve"]),
        ];
        let high = ThreadModel {
            reasoning: Some(ModelReasoning::High),
            ..ThreadModel::default()
        };
        for asked in [
            high,
            choice(None, Some("c/d")),
            choice(Some(ModelProvider::OpenRouter), None),
            choice(Some(ModelProvider::Claude), None),
        ] {
            for then in &mains[..3] {
                let first = args_for(then, &asked).unwrap();
                let kept = filled(&first);
                if first.model == ModelChoice::OpenRouter && first.model_name.is_none() {
                    // No model can run, so no thread opens.
                    continue;
                }
                for later in &mains {
                    let runs = args_for(later, &kept).unwrap();
                    assert_eq!(filled(&runs), kept, "{asked:?}");
                    assert_eq!((runs.model, runs.reasoning), (first.model, first.reasoning));
                }
            }
        }
    }

    #[cfg(feature = "claude")]
    #[test]
    fn a_filled_choice_names_the_default_model_of_claude() {
        let main = serve_args(&["lg", "serve", "--model", "claude"]);
        let harder = ThreadModel {
            reasoning: Some(ModelReasoning::High),
            ..ThreadModel::default()
        };
        let kept = filled(&args_for(&main, &harder).unwrap());
        assert_eq!(
            kept.line(),
            format!("claude {} high", littleguy_models::claude::DEFAULT_MODEL)
        );
    }

    #[test]
    fn another_provider_goes_through_the_relay_or_nowhere() {
        let claude = choice(Some(ModelProvider::Claude), None);
        // The key variable holds a token of the relay here.
        let alone = args_for(&main_chat(&["--base-url", "http://r/v1"]), &claude).unwrap_err();
        assert!(alone.to_string().contains("LG_MODEL_RELAY"), "{alone}");
        let main = main_chat(&[
            "--base-url",
            "http://z/llm/openrouter/v1",
            "--model-relay",
            "http://z/llm/",
        ]);
        let args = args_for(&main, &claude).unwrap();
        assert_eq!(args.model_name, None, "the name of another provider");
        assert_eq!(
            args.claude_endpoint.as_deref(),
            Some("http://z/llm/anthropic/v1/messages")
        );
        let plan = choice(Some(ModelProvider::ChatgptPlan), Some("gpt-x"));
        assert_eq!(
            args_for(&main, &plan).unwrap().base_url.as_deref(),
            Some("http://z/llm/chatgpt-plan/v1")
        );
        // With no relay at all, each provider gets its own key.
        let own = args_for(&main_chat(&[]), &claude).unwrap();
        assert_eq!((own.base_url, own.claude_endpoint), (None, None));
    }

    #[test]
    fn a_thread_needs_the_provider_before_its_model_name() {
        let maker = Maker {
            args: serve_args(&["lg", "serve", "--model", "offline"]),
            db: PathBuf::from("/d/lg.db"),
            keys: Arc::new(house_keys::HouseKeys::env_only(Arc::new(|_: &str| None))),
        };
        for (provider, enabled) in [
            (ModelProvider::OpenAi, cfg!(feature = "openai")),
            (ModelProvider::OpenRouter, cfg!(feature = "openai")),
            (ModelProvider::ChatgptPlan, cfg!(feature = "chatgpt-plan")),
        ] {
            let error = maker
                .build(&choice(Some(provider), None))
                .map(|_| ())
                .unwrap_err();
            let expected = if enabled { "model.name" } else { "feature" };
            assert!(
                format!("{error:#}").contains(expected),
                "{provider:?}: {error:#}"
            );
        }
    }

    #[cfg(all(feature = "claude", feature = "openai"))]
    #[test]
    fn a_choice_that_cannot_run_says_why() {
        let env = |var: &str| (var != "OPENAI_API_KEY").then(|| String::from("k"));
        let maker = Maker {
            args: main_chat(&[]),
            db: PathBuf::from("/d/lg.db"),
            keys: Arc::new(house_keys::HouseKeys::env_only(Arc::new(env))),
        };
        let built = |provider, name, reasoning| {
            let choice = ThreadModel {
                reasoning,
                ..choice(Some(provider), name)
            };
            maker
                .build(&choice)
                .map(|model| model.model_id().map(str::to_owned))
                .map_err(|error| format!("{error:#}"))
        };
        let high = Some(ModelReasoning::High);
        assert_eq!(
            built(ModelProvider::Claude, Some("claude-sonnet-5-5"), high),
            Ok(Some(String::from("claude-sonnet-5-5+effort:high")))
        );
        let off = built(ModelProvider::Claude, None, Some(ModelReasoning::None));
        let why = off.unwrap_err();
        assert!(
            why.contains("no off switch") && why.contains("model.reasoning"),
            "{why}"
        );
        let missing = built(ModelProvider::OpenAi, None, None).unwrap_err();
        assert!(missing.contains("model.name"), "{missing}");
        let key = built(ModelProvider::OpenAi, Some("gpt-x"), None);
        assert!(key.unwrap_err().contains("OPENAI_API_KEY"));
        let name = built(ModelProvider::OpenRouter, None, None);
        assert_eq!(name, Ok(Some(String::from("openrouter:a/b"))));
    }
}
