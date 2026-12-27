//! One call to the model of the assistant, outside a run. The prompt
//! optimizer and the search for real test cases use it.

use anyhow::Result;
use autumn_harvest_agent::{ChatMessage, ChatRequest, ChatRole, ContentPart};

use super::Refine;

impl Refine {
    /// One call to the model of the proposer, with `system` and `user`.
    /// Returns the text of the answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the model fails.
    pub async fn ask(&self, system: &str, user: &str) -> Result<String> {
        let request = ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, system),
                ChatMessage::text(ChatRole::User, user),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        let response = self
            .model
            .chat(&request)
            .await
            .map_err(|error| anyhow::anyhow!("the model call failed: {error}"))?;
        Ok(response
            .content
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect())
    }
}
