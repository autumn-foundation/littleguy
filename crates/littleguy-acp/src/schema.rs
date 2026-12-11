//! The messages of ACP version 1 that the bridge reads and writes.
//!
//! The bridge keeps its own small copy of the schema. The published
//! `agent-client-protocol` crates turn on the `preserve_order` feature of
//! `serde_json`. Cargo unifies features, so that dependency changes the
//! key order of every JSON map in `lg`, the stored and hashed ones too.
//! Each type here has only the fields that the bridge uses. A field that
//! the editor sends and the bridge does not use is ignored.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version that the bridge speaks.
pub const PROTOCOL_VERSION: u16 = 1;

/// A piece of content in a prompt or an update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Text.
    Text {
        /// The text.
        text: String,
    },
    /// A link to a resource, such as a file of the editor.
    ResourceLink {
        /// The name of the resource.
        name: String,
        /// The URI of the resource.
        uri: String,
    },
    /// An image.
    Image {},
    /// Audio.
    Audio {},
    /// An embedded resource.
    Resource {},
    /// A kind that a later version adds.
    #[serde(other)]
    Unknown,
}

impl ContentBlock {
    /// A text block.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }
}

/// The kind of a tool call, which picks its icon in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// It reads.
    Read,
    /// It changes something.
    Edit,
    /// It searches.
    Search,
    /// It runs code or a command.
    Execute,
    /// It fetches from the network.
    Fetch,
    /// Any other call.
    Other,
}

/// The state of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// It waits, for example for an approval.
    Pending,
    /// It runs.
    InProgress,
    /// It ended well.
    Completed,
    /// It failed.
    Failed,
}

/// Why a prompt ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The turn ended.
    EndTurn,
    /// The assistant ended the turn with no answer.
    Refusal,
    /// The editor cancelled the prompt.
    Cancelled,
}

/// The `initialize` request. The bridge reads only the version.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeRequest {
    /// The newest version that the editor speaks.
    pub protocol_version: u16,
}

/// The answer to `initialize`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResponse {
    /// The version of the session.
    pub protocol_version: u16,
    /// What the agent can do.
    pub agent_capabilities: AgentCapabilities,
    /// The ways to sign in. The bridge needs none.
    pub auth_methods: Vec<Value>,
    /// The name and version of the agent.
    pub agent_info: Implementation,
}

/// What the agent can do.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    /// Whether the agent loads an earlier session.
    pub load_session: bool,
    /// The content that a prompt may hold.
    pub prompt_capabilities: PromptCapabilities,
}

/// The content that a prompt may hold, past text and resource links.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCapabilities {
    /// Images.
    pub image: bool,
    /// Audio.
    pub audio: bool,
    /// Embedded resources.
    pub embedded_context: bool,
}

/// A name and a version.
#[derive(Debug, Clone, Serialize)]
pub struct Implementation {
    /// The name.
    pub name: String,
    /// The version.
    pub version: String,
}

/// The `session/new` request.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionRequest {
    /// The MCP servers of the editor. The bridge does not use them.
    #[serde(default)]
    pub mcp_servers: Vec<Value>,
}

/// The answer to `session/new`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResponse {
    /// The id of the new session.
    pub session_id: String,
}

/// The `session/prompt` request.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    /// The session.
    pub session_id: String,
    /// The content of the prompt.
    pub prompt: Vec<ContentBlock>,
}

/// The answer to `session/prompt`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResponse {
    /// Why the prompt ended.
    pub stop_reason: StopReason,
}

/// The `session/cancel` notification.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelNotification {
    /// The session.
    pub session_id: String,
}

/// The `session/update` notification.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNotification {
    /// The session.
    pub session_id: String,
    /// The update.
    pub update: SessionUpdate,
}

/// One update of a session.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    /// A piece of the answer.
    AgentMessageChunk {
        /// The piece.
        content: ContentBlock,
    },
    /// A tool call starts.
    ToolCall(ToolCall),
    /// A tool call changes.
    ToolCallUpdate(ToolCallUpdate),
    /// The slash commands.
    AvailableCommandsUpdate {
        /// The commands.
        #[serde(rename = "availableCommands")]
        available_commands: Vec<AvailableCommand>,
    },
}

/// A tool call as it starts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    /// The id of the call.
    pub tool_call_id: String,
    /// The title that the editor shows.
    pub title: String,
    /// The name of the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The kind of the call.
    pub kind: ToolKind,
    /// The state of the call.
    pub status: ToolCallStatus,
    /// The input of the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
}

/// A change of a tool call. A field that is `None` stays as it was.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdate {
    /// The id of the call.
    pub tool_call_id: String,
    /// The new title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The new kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    /// The new state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
    /// The new content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<ToolCallContent>>,
}

impl ToolCallUpdate {
    /// An update of `id` that changes nothing yet.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            tool_call_id: id.into(),
            title: None,
            kind: None,
            status: None,
            content: None,
        }
    }
}

/// Content of a tool call.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallContent {
    /// A content block.
    Content {
        /// The block.
        content: ContentBlock,
    },
}

impl ToolCallContent {
    /// Content that shows `text`.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Content {
            content: ContentBlock::text(text),
        }
    }
}

/// A slash command.
#[derive(Debug, Clone, Serialize)]
pub struct AvailableCommand {
    /// The name, with no slash.
    pub name: String,
    /// What the command does.
    pub description: String,
    /// The argument that the command takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<CommandInput>,
}

/// The argument of a slash command.
#[derive(Debug, Clone, Serialize)]
pub struct CommandInput {
    /// The hint that the editor shows for it.
    pub hint: String,
}

/// The `session/request_permission` request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionRequest {
    /// The session.
    pub session_id: String,
    /// The call that waits.
    pub tool_call: ToolCallUpdate,
    /// The choices.
    pub options: Vec<PermissionOption>,
}

/// One choice of a permission request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    /// The id that the answer names.
    pub option_id: String,
    /// The label.
    pub name: String,
    /// The kind of choice.
    pub kind: PermissionOptionKind,
}

/// The kind of a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    /// It allows this call.
    AllowOnce,
    /// It refuses this call.
    RejectOnce,
}

/// The answer to `session/request_permission`.
#[derive(Debug, Clone, Deserialize)]
pub struct RequestPermissionResponse {
    /// What the person chose.
    pub outcome: RequestPermissionOutcome,
}

/// What the person chose.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RequestPermissionOutcome {
    /// The prompt was cancelled first.
    Cancelled,
    /// The person picked an option.
    Selected {
        /// The option.
        #[serde(rename = "optionId")]
        option_id: String,
    },
}

#[cfg(test)]
mod tests;
