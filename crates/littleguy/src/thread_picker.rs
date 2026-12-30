//! The model of a new side thread, as the owner names it (ADR
//! `a-new-thread-names-its-model`): the flags of `lg threads new`. The form of
//! the chat page is in `web/pages/threads/picker.rs`.

use clap::Args;
use littleguy_core::thread_model::ThreadModel;

use crate::{ModelChoice, ReasoningChoice};

/// The model flags of `lg threads new`. Without one, the thread runs on the
/// model of the main chat.
#[derive(Debug, Args)]
pub struct ModelFlags {
    /// The provider of the thread. Without it, the one of the main chat.
    #[arg(long, value_enum)]
    provider: Option<ModelChoice>,
    /// The model name, as the provider writes it.
    #[arg(long)]
    model_name: Option<String>,
    /// How hard the model thinks.
    #[arg(long, value_enum)]
    reasoning: Option<ReasoningChoice>,
}

impl ModelFlags {
    /// The choice of the flags, or `None` when they name nothing.
    #[must_use]
    pub fn choice(self) -> Option<ThreadModel> {
        let choice = ThreadModel {
            provider: self.provider.map(Into::into),
            name: self.model_name,
            reasoning: self.reasoning.map(Into::into),
        };
        (choice != ThreadModel::default()).then_some(choice)
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use littleguy_core::{ModelProvider, ModelReasoning};

    use super::*;
    use crate::protocol::Request;
    use crate::threads_command::ThreadsCommand;
    use crate::{Cli, Command};

    /// The model of the request that `lg threads new` with `words` sends.
    fn asked(words: &[&str]) -> Option<ThreadModel> {
        let all = [&["lg", "threads", "new"], words].concat();
        let Command::Threads { command } = Cli::try_parse_from(all).unwrap().command else {
            panic!("not threads");
        };
        match ThreadsCommand::request(command) {
            Request::SubthreadOpen { model, .. } => model,
            other => panic!("not an open: {other:?}"),
        }
    }

    #[test]
    fn a_new_thread_takes_a_model_from_its_flags() {
        assert_eq!(asked(&["Docs"]), None);
        let words = "Docs --provider openrouter --model-name a/b --reasoning xhigh";
        assert_eq!(
            asked(&words.split(' ').collect::<Vec<_>>()),
            Some(ThreadModel {
                provider: Some(ModelProvider::OpenRouter),
                name: Some(String::from("a/b")),
                reasoning: Some(ModelReasoning::XHigh),
            })
        );
        let high = ThreadModel {
            reasoning: Some(ModelReasoning::High),
            ..ThreadModel::default()
        };
        assert_eq!(asked(&["--reasoning", "high"]), Some(high));
    }
}
