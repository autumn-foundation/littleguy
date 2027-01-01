//! MCP servers as tools.
//!
//! Each `[[mcp.server]]` of the config becomes one [`Connection`]. At open,
//! [`connect`] lists the tools of each server. Each tool becomes one
//! [`McpTool`], named `<server>__<tool>`. The server config sets the flow
//! labels and the effect of each tool. The server cannot set them, because
//! a server must not choose its own trust.
//!
//! A child process gets only `PATH`, `HOME` and the variables that its
//! config names. So a server never sees the Discord token or a model key.
//!
//! The client speaks both protocol eras (ADR `mcp-protocol-eras`). It
//! probes each server with a modern `server/discover` at the newest
//! revision, and falls back to the legacy `initialize` when the server
//! does not speak it or stays silent for ten seconds.
//!
//! A call that fails on a closed connection is not sent again. The server
//! may have run it, and a second send could repeat a side effect. The next
//! call opens a new connection.
//!
//! A server that does not answer at the open keeps the tools of its last
//! list ([`Listings`], ADR `a-late-mcp-server-keeps-its-tools`).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext, ToolEffect};
use littleguy_core::fault::{self, Fault};
use littleguy_core::mcp_meta::McpMeta;
use littleguy_core::refusal::refused;
use littleguy_core::{McpServer, McpTransport};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, ErrorCode, ProtocolVersion,
    RequestMetaObject, Tool as ListedTool,
};
use rmcp::service::{
    ClientLifecycleMode, ClientServiceExt, RoleClient, RunningService, ServiceError,
};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use serde_json::Value;
use thiserror::Error;

use crate::{clip, refuse, tls};

mod listings;

pub use listings::Listings;

/// The text between the server id and the tool name.
pub const SEPARATOR: &str = "__";

/// The longest tool name that a model provider takes.
pub const MAX_TOOL_NAME: usize = 64;

/// The most characters of one tool description.
pub const MAX_DESCRIPTION_CHARS: usize = 1_024;

/// How long a connect and the tool list may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// A refresh need not hold up the daemon for a full handshake and list.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(2);

/// How often [`connect_known`] asks a server that has no known list and
/// does not answer in time. A server that sleeps can need longer than one
/// [`CONNECT_TIMEOUT`] to wake.
pub const LIST_TRIES: u32 = 3;

/// The variables that every child process gets.
pub const BASE_ENV: [&str; 2] = ["PATH", "HOME"];

/// An open MCP client.
pub type Client = RunningService<RoleClient, ()>;

/// Reads one variable of the daemon environment.
pub type Vars = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Opens a new client. A test opens one over an in-memory pipe.
pub type Connector = Box<dyn Fn() -> BoxFuture<'static, Result<Client, McpError>> + Send + Sync>;

/// Why a server gave no tools.
#[derive(Debug, Error)]
pub enum McpError {
    /// The child process did not start.
    #[error("the server process did not start: {0}")]
    Spawn(String),
    /// The variable of the bearer token is not set.
    #[error("the variable {0} of the bearer token is not set")]
    Bearer(String),
    /// The MCP handshake failed.
    #[error("the server did not answer the MCP handshake: {0}")]
    Handshake(String),
    /// The tool list failed.
    #[error("the server did not list its tools: {0}")]
    List(String),
    /// The connect or the list took too long.
    #[error("the server did not answer within {0:?}")]
    Timeout(Duration),
}

/// The tools of the servers, and why each server that did not list failed.
#[derive(Debug, Default)]
pub struct McpTools {
    /// The tools, in config order, and in name order within a server.
    pub tools: Vec<Arc<dyn Tool>>,
    /// Each server that gave no tools, and why.
    pub failed: Vec<(String, McpError)>,
    /// Each server that did not list now, and why. Its tools come from its
    /// known list.
    pub remembered: Vec<(String, McpError)>,
    /// Each server tool that was left out, and why.
    pub skipped: Vec<String>,
}

/// Opens each server in `servers` and lists its tools. A server that fails
/// gives no tools and goes into [`McpTools::failed`]. `vars` reads the
/// variables that a server config names.
pub async fn connect(servers: &[McpServer], vars: &Vars) -> McpTools {
    connect_with_meta(servers, vars, &McpMeta::default()).await
}

/// Opens each server as [`connect`] does. Each `tools/call` carries the
/// fields of `meta` in its `_meta`, as `lg run --mcp-meta` asks (ADR
/// `lessons-prove-their-gain`).
pub async fn connect_with_meta(servers: &[McpServer], vars: &Vars, meta: &McpMeta) -> McpTools {
    connect_known(servers, vars, meta, &mut Listings::default()).await
}

/// Opens each server as [`connect_with_meta`] does, all at once.
///
/// A server that lists its tools puts the list in `known`. A server that
/// does not list keeps the tools of its list in `known`, and goes into
/// [`McpTools::remembered`]. After a timeout the first call opens the
/// connection. A server with a known list gets two seconds to refresh it.
/// Without one it gets [`LIST_TRIES`] tries on timeout.
pub async fn connect_known(
    servers: &[McpServer],
    vars: &Vars,
    meta: &McpMeta,
    known: &mut Listings,
) -> McpTools {
    known.keep(servers);
    let connections: Vec<_> = servers
        .iter()
        .map(|server| Connection::with_meta(server.clone(), connector(server, vars), meta.clone()))
        .collect();
    // The asks run inside this call and not in tasks of their own, so
    // nothing goes on when the caller gives up.
    let asks = futures_util::future::join_all(
        connections
            .iter()
            .map(|connection| connection.list_patiently(known.get(&connection.server).is_some())),
    )
    .await;
    let mut all = McpTools::default();
    let mut names = BTreeSet::new();
    // The names go in config order, so the server that answers first does
    // not decide which of two tools with one name stays.
    for (connection, listed) in connections.iter().zip(asks) {
        let server = &connection.server;
        let listed = match listed {
            Ok(listed) => {
                known.put(server, listed.clone());
                listed
            }
            Err(error) => {
                // A call needs the token too, so its tools could never run.
                let last = match error {
                    McpError::Bearer(_) => None,
                    _ => known.get(server),
                };
                let Some(last) = last else {
                    all.failed.push((server.id.clone(), error));
                    continue;
                };
                all.remembered.push((server.id.clone(), error));
                last.to_vec()
            }
        };
        let (tools, skipped) = connection.named(listed, &mut names);
        all.tools.extend(tools);
        all.skipped.extend(skipped);
    }
    all
}

/// The connector of `server`.
fn connector(server: &McpServer, vars: &Vars) -> Connector {
    let transport = server.transport.clone();
    let vars = Arc::clone(vars);
    Box::new(move || {
        let transport = transport.clone();
        let vars = Arc::clone(&vars);
        Box::pin(async move { open(&transport, &vars).await })
    })
}

/// How a client opens: a modern probe at the newest revision first, then
/// the legacy handshake at the newest legacy revision.
#[must_use]
pub fn lifecycle() -> ClientLifecycleMode {
    ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::LATEST],
        legacy_version: Some(ProtocolVersion::LATEST_WITH_INITIALIZE),
    }
}

/// Opens one client on `transport`.
async fn open(transport: &McpTransport, vars: &Vars) -> Result<Client, McpError> {
    let handshake = |e: rmcp::service::ClientInitializeError| McpError::Handshake(e.to_string());
    match transport {
        McpTransport::Stdio { command, args, env } => {
            let mut cmd = tokio::process::Command::new(command);
            cmd.args(args).env_clear();
            for name in BASE_ENV
                .iter()
                .copied()
                .chain(env.iter().map(String::as_str))
            {
                if let Some(value) = vars(name) {
                    cmd.env(name, value);
                }
            }
            let (child, _) = TokioChildProcess::builder(cmd)
                .stderr(std::process::Stdio::inherit())
                .spawn()
                .map_err(|e| McpError::Spawn(e.to_string()))?;
            ().serve_with_lifecycle(child, lifecycle())
                .await
                .map_err(handshake)
        }
        McpTransport::Http { url, bearer_env } => {
            tls();
            let mut config = StreamableHttpClientTransportConfig::with_uri(url.as_str());
            if let Some(name) = bearer_env {
                let token = vars(name).ok_or_else(|| McpError::Bearer(name.clone()))?;
                config = config.auth_header(token);
            }
            let transport = StreamableHttpClientTransport::from_config(config);
            ().serve_with_lifecycle(transport, lifecycle())
                .await
                .map_err(handshake)
        }
    }
}

/// `params` with the fields of `extra` and the trace context `fields` in
/// `_meta`.
///
/// The trace fields follow MCP SEP-414 (ADR `opentelemetry`), so the
/// server, such as the gateway of zerg, continues the trace of the run.
/// The fields of `extra` are those of `lg run --mcp-meta` (ADR
/// `lessons-prove-their-gain`). [`McpMeta`] refuses a trace name, so the
/// two never meet. Should a reader give another name, its trace field
/// still wins.
#[must_use]
pub fn with_trace(
    mut params: CallToolRequestParams,
    extra: &McpMeta,
    fields: Vec<(String, String)>,
) -> CallToolRequestParams {
    if fields.is_empty() && extra.is_empty() {
        return params;
    }
    let meta = params.meta.get_or_insert_with(RequestMetaObject::new);
    for (name, value) in extra.fields() {
        meta.insert(name.clone(), Value::String(value.clone()));
    }
    for (name, value) in fields {
        meta.insert(name, Value::String(value));
    }
    params
}

/// The model name of `tool` on `server`, or `None` when it does not fit.
///
/// Each character outside `A-Z a-z 0-9 _ -` becomes `_`, because model
/// providers take only those. A name over [`MAX_TOOL_NAME`] is refused, not
/// cut, because a cut can make two tools share one name.
#[must_use]
pub fn tool_name(server: &str, tool: &str) -> Option<String> {
    let plain: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = format!("{server}{SEPARATOR}{plain}");
    (!tool.is_empty() && name.len() <= MAX_TOOL_NAME).then_some(name)
}

/// The text that the model reads for `result`.
///
/// Structured content wins, because it holds the full answer. Otherwise
/// the text blocks join with new lines. Each other block becomes a short
/// note. The model reads all of it: a second call could repeat what the
/// tool did, so a result has no pages.
#[must_use]
pub fn result_text(result: &CallToolResult) -> String {
    result.structured_content.as_ref().map_or_else(
        || {
            result
                .content
                .iter()
                .map(block_text)
                .collect::<Vec<_>>()
                .join("\n")
        },
        Value::to_string,
    )
}

/// The text of one content block.
fn block_text(block: &ContentBlock) -> String {
    if let Some(text) = block.as_text() {
        return text.text.clone();
    }
    let kind = serde_json::to_value(block)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| String::from("other"));
    format!("[a {kind} block is not shown]")
}

/// One server, and its client while the client is open.
pub struct Connection {
    server: McpServer,
    connector: Connector,
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
    /// The `_meta` fields of each call.
    meta: McpMeta,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("server", &self.server.id)
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// A connection to `server` that opens with `connector`. It opens no
    /// client yet.
    #[must_use]
    pub fn new(server: McpServer, connector: Connector) -> Arc<Self> {
        Self::with_meta(server, connector, McpMeta::default())
    }

    /// A connection as [`Self::new`] makes it, whose calls carry the
    /// fields of `meta` in their `_meta`.
    #[must_use]
    pub fn with_meta(server: McpServer, connector: Connector, meta: McpMeta) -> Arc<Self> {
        Arc::new(Self {
            server,
            connector,
            client: tokio::sync::Mutex::new(None),
            meta,
        })
    }

    /// The open client, or a new one.
    async fn client(&self) -> Result<Arc<Client>, McpError> {
        // The lock is held across the connect, so two calls never open two
        // clients at once.
        let mut held = self.client.lock().await;
        let open = held
            .as_ref()
            .filter(|client| !client.is_transport_closed())
            .map(Arc::clone);
        if let Some(client) = open {
            drop(held);
            return Ok(client);
        }
        let client = tokio::time::timeout(CONNECT_TIMEOUT, (self.connector)())
            .await
            .map_err(|_| McpError::Timeout(CONNECT_TIMEOUT))??;
        let client = Arc::new(client);
        *held = Some(Arc::clone(&client));
        drop(held);
        Ok(client)
    }

    /// Drops the client, so the next call opens a new one.
    async fn forget(&self) {
        self.client.lock().await.take();
    }

    /// Lists the tools of the server. `names` holds the names taken so far.
    /// Returns the tools, and a note for each tool that was left out.
    ///
    /// # Errors
    ///
    /// Returns an error when the server does not open or does not list.
    pub async fn tools(
        self: &Arc<Self>,
        names: &mut BTreeSet<String>,
    ) -> Result<(Vec<Arc<dyn Tool>>, Vec<String>), McpError> {
        Ok(self.named(self.list().await?, names))
    }

    /// Lists the tools of the server, in name order.
    async fn list(&self) -> Result<Vec<ListedTool>, McpError> {
        let client = self.client().await?;
        let mut listed = tokio::time::timeout(CONNECT_TIMEOUT, client.list_all_tools())
            .await
            .map_err(|_| McpError::Timeout(CONNECT_TIMEOUT))?
            .map_err(|e| McpError::List(e.to_string()))?;
        // A server may list its tools in any order, and a new order at a
        // restart would change the tools of each request. The tools are the
        // head of the prompt cache, so one new order would miss it all
        // (ADR `a-tick-shows-the-chat-tools`). Name order also decides which
        // of two tools with one name stays.
        listed.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(listed)
    }

    /// Give a refresh one short deadline across both connect and list.
    /// Only a server without a saved list gets retries on timeout.
    async fn list_patiently(&self, has_list: bool) -> Result<Vec<ListedTool>, McpError> {
        let mut left = if has_list { 1 } else { LIST_TRIES };
        loop {
            left = left.saturating_sub(1);
            let result = if has_list {
                tokio::time::timeout(REFRESH_TIMEOUT, self.list())
                    .await
                    .unwrap_or(Err(McpError::Timeout(REFRESH_TIMEOUT)))
            } else {
                self.list().await
            };
            match result {
                Err(error @ McpError::Timeout(_)) => {
                    // The next attempt may be the first call of a remembered tool.
                    self.forget().await;
                    if left == 0 {
                        return Err(error);
                    }
                }
                other => return other,
            }
        }
    }

    /// The tools of `listed` that the config keeps, and a note for each tool
    /// that was left out. `names` holds the names taken so far.
    fn named(
        self: &Arc<Self>,
        listed: Vec<ListedTool>,
        names: &mut BTreeSet<String>,
    ) -> (Vec<Arc<dyn Tool>>, Vec<String>) {
        let id = &self.server.id;
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut skipped = Vec::new();
        let mut seen = BTreeSet::new();
        for tool in listed {
            let mcp_name = tool.name.to_string();
            seen.insert(mcp_name.clone());
            let kept = self
                .server
                .tools
                .as_ref()
                .is_none_or(|k| k.contains(&mcp_name));
            if !kept {
                continue;
            }
            let Some(name) = tool_name(id, &mcp_name) else {
                skipped.push(format!("{id}: the tool `{mcp_name}` has no name that fits"));
                continue;
            };
            if !names.insert(name.clone()) {
                skipped.push(format!(
                    "{id}: the tool `{mcp_name}` repeats the name {name}"
                ));
                continue;
            }
            let about = tool.description.as_deref().unwrap_or("An MCP tool.");
            let (about, _) = clip(&format!("[{id}] {about}"), MAX_DESCRIPTION_CHARS);
            tools.push(Arc::new(McpTool {
                name,
                mcp_name,
                description: about,
                schema: Value::Object((*tool.input_schema).clone()),
                connection: Arc::clone(self),
            }));
        }
        for wanted in self.server.tools.iter().flatten() {
            if !seen.contains(wanted) {
                skipped.push(format!("{id}: the server has no tool `{wanted}`"));
            }
        }
        // A tool name replaces each odd character of the server name, so
        // the two names can sort in different orders. The tools go in the
        // order of the names that the model sees.
        tools.sort_by(|a, b| a.name().cmp(b.name()));
        (tools, skipped)
    }

    /// Calls the tool `name` with `arguments`.
    async fn call(
        &self,
        name: &str,
        arguments: Option<serde_json::Map<String, Value>>,
    ) -> Result<CallToolResult, AgentError> {
        let id = &self.server.id;
        let client = self.client().await.map_err(|e| {
            // The call changed nothing, but the agent did nothing wrong.
            Fault::Service.mark();
            refused(format!("the MCP server {id} is not open: {e}"))
        })?;
        let mut params = CallToolRequestParams::new(name.to_owned());
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        let params = with_trace(params, &self.meta, littleguy_core::trace_context::current());
        let bound = Duration::from_secs(self.server.timeout_secs);
        let Ok(answer) = tokio::time::timeout(bound, client.call_tool(params)).await else {
            return Err(refuse(format!(
                "the MCP server {id} did not answer within {bound:?}"
            )));
        };
        match answer {
            Ok(result) => Ok(result),
            Err(error @ (ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
                self.forget().await;
                Err(refuse(format!(
                    "the connection to the MCP server {id} closed ({error}). \
                     The call may have run. The next call opens a new connection"
                )))
            }
            Err(error) => {
                if matches!(&error, ServiceError::McpError(data)
                    if data.code == ErrorCode::INVALID_PARAMS)
                {
                    Fault::Agent.mark();
                }
                Err(refuse(format!(
                    "the MCP server {id} refused the call: {error}"
                )))
            }
        }
    }
}

/// Whose fault the error `result` is, when the server says so. The word
/// changes only the telemetry, never what the engine does with the call.
fn fault_of(result: &CallToolResult) -> Option<Fault> {
    let word = result.meta.as_ref()?.get(fault::META)?.as_str()?;
    Fault::of(word)
}

/// One tool of an MCP server.
pub struct McpTool {
    name: String,
    mcp_name: String,
    description: String,
    schema: Value,
    connection: Arc<Connection>,
}

impl fmt::Debug for McpTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpTool")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl McpTool {
    /// The name of the tool on its server.
    #[must_use]
    pub fn mcp_name(&self) -> &str {
        &self.mcp_name
    }

    /// Runs the tool on `input`, a JSON object.
    ///
    /// # Errors
    ///
    /// Returns a tool error when the input is not an object, the call
    /// fails, or the server answers with an error result.
    pub async fn run(&self, input: Value) -> Result<Value, AgentError> {
        let arguments = match input {
            Value::Object(map) => Some(map),
            Value::Null => None,
            _ => return Err(refused("the input of an MCP tool is a JSON object")),
        };
        let result = self.connection.call(&self.mcp_name, arguments).await?;
        let text = result_text(&result);
        if result.is_error == Some(true) {
            if let Some(fault) = fault_of(&result) {
                fault.mark();
            }
            return Err(refuse(format!("the tool {} failed: {text}", self.name)));
        }
        Ok(Value::String(text))
    }
}

impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        self.schema.clone()
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(self.run(input))
    }

    fn effect(&self) -> ToolEffect {
        self.connection.server.effect
    }

    fn labels(&self) -> &[String] {
        &self.connection.server.labels
    }
}

#[cfg(test)]
mod tests;
