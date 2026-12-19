//! A rewritten request of a model wrapper, built from its new parts.
//!
//! A wrapper of the model stack that changes the messages or the tools of
//! a request builds a new request around them. The struct update
//! `..request.clone()` clones the whole request first, the transcript and
//! each tool schema included, and then drops the parts that it replaces.
//! These functions clone only the parts that stay.
//!
//! Each function names every field of [`ChatRequest`]. A field that a later
//! engine adds fails the build here, so no rewrite drops it quietly.

use autumn_harvest_agent::{ChatMessage, ChatRequest, ToolDefinition};

/// `request` with `messages` and `tools` in place of its own.
#[must_use]
pub const fn with_parts(
    request: &ChatRequest,
    messages: Vec<ChatMessage>,
    tools: Vec<ToolDefinition>,
) -> ChatRequest {
    let ChatRequest {
        messages: _,
        tools: _,
        max_tokens,
        temperature,
        draw,
    } = request;
    ChatRequest {
        messages,
        tools,
        max_tokens: *max_tokens,
        temperature: *temperature,
        draw: *draw,
    }
}

/// `request` with `messages` in place of its own.
#[cfg(any(
    feature = "masking",
    feature = "op-plan",
    feature = "skill-catalog",
    feature = "skills",
    feature = "steady-window"
))]
#[must_use]
pub fn with_messages(request: &ChatRequest, messages: Vec<ChatMessage>) -> ChatRequest {
    with_parts(request, messages, request.tools.clone())
}

/// `request` with `tools` in place of its own.
#[cfg(feature = "skill-catalog")]
#[must_use]
pub fn with_tools(request: &ChatRequest, tools: Vec<ToolDefinition>) -> ChatRequest {
    with_parts(request, request.messages.clone(), tools)
}

#[cfg(test)]
mod tests {
    use super::*;
    use autumn_harvest_agent::{ChatRole, ContentPart, DrawId};
    use serde_json::json;

    fn request() -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "be brief"),
                ChatMessage::text(ChatRole::User, "hello"),
            ],
            tools: vec![ToolDefinition {
                name: "web_fetch".into(),
                description: "Fetch a page.".into(),
                input_schema: json!({"type": "object"}),
            }],
            max_tokens: Some(512),
            temperature: Some(0.25),
            draw: Some(DrawId::new(3)),
        }
    }

    fn other_messages() -> Vec<ChatMessage> {
        vec![ChatMessage {
            role: ChatRole::User,
            content: vec![ContentPart::Text("changed".into())],
        }]
    }

    fn other_tools() -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "notes".into(),
            description: "Read notes.".into(),
            input_schema: json!({"type": "object", "properties": {}}),
        }]
    }

    #[test]
    fn with_parts_is_the_struct_update_of_the_whole_clone() {
        let request = request();
        let built = with_parts(&request, other_messages(), other_tools());
        let updated = ChatRequest {
            messages: other_messages(),
            tools: other_tools(),
            ..request
        };
        assert_eq!(built, updated);
    }

    #[cfg(any(
        feature = "masking",
        feature = "op-plan",
        feature = "skill-catalog",
        feature = "skills",
        feature = "steady-window"
    ))]
    #[test]
    fn with_messages_keeps_the_tools_and_the_settings() {
        let request = request();
        let built = with_messages(&request, other_messages());
        let updated = ChatRequest {
            messages: other_messages(),
            ..request
        };
        assert_eq!(built, updated);
    }

    #[cfg(feature = "skill-catalog")]
    #[test]
    fn with_tools_keeps_the_messages_and_the_settings() {
        let request = request();
        let built = with_tools(&request, other_tools());
        let updated = ChatRequest {
            tools: other_tools(),
            ..request
        };
        assert_eq!(built, updated);
    }

    #[cfg(any(
        feature = "masking",
        feature = "op-plan",
        feature = "skill-catalog",
        feature = "skills",
        feature = "steady-window"
    ))]
    #[test]
    fn a_request_without_settings_stays_without_them() {
        let request = ChatRequest {
            max_tokens: None,
            temperature: None,
            draw: None,
            ..request()
        };
        let built = with_messages(&request, other_messages());
        assert_eq!(built.max_tokens, None);
        assert_eq!(built.temperature, None);
        assert_eq!(built.draw, None);
    }
}
