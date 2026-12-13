use serde_json::json;

use super::*;

#[test]
fn a_prompt_reads_each_kind_of_block() {
    let request: PromptRequest = serde_json::from_value(json!({
        "sessionId": "s",
        "prompt": [
            {"type": "text", "text": "Fix this:"},
            {"type": "resource_link", "name": "main.rs", "uri": "file:///w/main.rs", "size": 3},
            {"type": "image", "data": "AA==", "mimeType": "image/png"},
            {"type": "audio", "data": "AA==", "mimeType": "audio/wav"},
            {"type": "resource", "resource": {"uri": "file:///x", "text": "x"}},
            {"type": "hologram"}
        ]
    }))
    .unwrap();
    assert_eq!(request.session_id, "s");
    assert_eq!(
        request.prompt,
        vec![
            ContentBlock::text("Fix this:"),
            ContentBlock::ResourceLink {
                name: String::from("main.rs"),
                uri: String::from("file:///w/main.rs"),
            },
            ContentBlock::Image {},
            ContentBlock::Audio {},
            ContentBlock::Resource {},
            ContentBlock::Unknown,
        ]
    );
}

#[test]
fn the_requests_ignore_fields_they_do_not_use() {
    let init: InitializeRequest = serde_json::from_value(json!({
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": true}}
    }))
    .unwrap();
    assert_eq!(init.protocol_version, 1);
    let new: NewSessionRequest = serde_json::from_value(json!({
        "cwd": "/w",
        "mcpServers": [{"name": "x", "command": "y", "args": [], "env": []}]
    }))
    .unwrap();
    assert_eq!(new.mcp_servers.len(), 1);
    let bare: NewSessionRequest = serde_json::from_value(json!({"cwd": "/w"})).unwrap();
    assert_eq!(bare.mcp_servers, Vec::<Value>::new());
    let cancel: CancelNotification =
        serde_json::from_value(json!({"sessionId": "s", "_meta": {}})).unwrap();
    assert_eq!(cancel.session_id, "s");
}

#[test]
fn the_updates_have_the_shape_of_the_protocol() {
    let chunk = SessionNotification {
        session_id: String::from("s"),
        update: SessionUpdate::AgentMessageChunk {
            content: ContentBlock::text("hi"),
        },
    };
    assert_eq!(
        serde_json::to_value(chunk).unwrap(),
        json!({"sessionId": "s", "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "hi"}
        }})
    );
    let call = SessionUpdate::ToolCall(ToolCall {
        tool_call_id: String::from("t-1"),
        title: String::from("now"),
        name: Some(String::from("now")),
        kind: ToolKind::Read,
        status: ToolCallStatus::InProgress,
        raw_input: None,
    });
    assert_eq!(
        serde_json::to_value(call).unwrap(),
        json!({"sessionUpdate": "tool_call", "toolCallId": "t-1", "title": "now",
               "name": "now", "kind": "read", "status": "in_progress"})
    );
    let mut update = ToolCallUpdate::new("t-1");
    update.status = Some(ToolCallStatus::Completed);
    update.content = Some(vec![ToolCallContent::text("done")]);
    assert_eq!(
        serde_json::to_value(SessionUpdate::ToolCallUpdate(update)).unwrap(),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "t-1",
               "status": "completed",
               "content": [{"type": "content", "content": {"type": "text", "text": "done"}}]})
    );
    let commands = SessionUpdate::AvailableCommandsUpdate {
        available_commands: vec![AvailableCommand {
            name: String::from("spend"),
            description: String::from("Spend."),
            input: Some(CommandInput {
                hint: String::from("days"),
            }),
        }],
    };
    assert_eq!(
        serde_json::to_value(commands).unwrap(),
        json!({"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "spend", "description": "Spend.", "input": {"hint": "days"}}
        ]})
    );
}

#[test]
fn the_answers_have_the_shape_of_the_protocol() {
    let init = InitializeResponse {
        protocol_version: PROTOCOL_VERSION,
        agent_capabilities: AgentCapabilities {
            load_session: false,
            prompt_capabilities: PromptCapabilities::default(),
        },
        auth_methods: Vec::new(),
        agent_info: Implementation {
            name: String::from("littleguy"),
            version: String::from("0.1.0"),
        },
    };
    assert_eq!(
        serde_json::to_value(init).unwrap(),
        json!({"protocolVersion": 1,
               "agentCapabilities": {"loadSession": false, "promptCapabilities":
                   {"image": false, "audio": false, "embeddedContext": false}},
               "authMethods": [],
               "agentInfo": {"name": "littleguy", "version": "0.1.0"}})
    );
    assert_eq!(
        serde_json::to_value(PromptResponse {
            stop_reason: StopReason::EndTurn
        })
        .unwrap(),
        json!({"stopReason": "end_turn"})
    );
    let permission = RequestPermissionRequest {
        session_id: String::from("s"),
        tool_call: ToolCallUpdate::new("approval-9"),
        options: vec![PermissionOption {
            option_id: String::from("approve"),
            name: String::from("Approve"),
            kind: PermissionOptionKind::AllowOnce,
        }],
    };
    assert_eq!(
        serde_json::to_value(permission).unwrap(),
        json!({"sessionId": "s", "toolCall": {"toolCallId": "approval-9"},
               "options": [{"optionId": "approve", "name": "Approve", "kind": "allow_once"}]})
    );
}

#[test]
fn a_permission_answer_reads_both_outcomes() {
    let selected: RequestPermissionResponse =
        serde_json::from_value(json!({"outcome": {"outcome": "selected", "optionId": "approve"}}))
            .unwrap();
    assert_eq!(
        selected.outcome,
        RequestPermissionOutcome::Selected {
            option_id: String::from("approve")
        }
    );
    let cancelled: RequestPermissionResponse =
        serde_json::from_value(json!({"outcome": {"outcome": "cancelled"}})).unwrap();
    assert_eq!(cancelled.outcome, RequestPermissionOutcome::Cancelled);
}
