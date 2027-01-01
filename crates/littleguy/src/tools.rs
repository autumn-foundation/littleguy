//! The tools of the assistant: web fetch, web search, workspace files, its
//! own run log ([`crate::runlog`]) and the tools of the MCP servers.
//!
//! `[tools]` turns each one on or off. Web search also needs the Brave
//! Search API key [`SEARCH_KEY_ENV`], sealed with `lg keys` or set in the
//! environment (ADR 0040). The key never goes in the config file, and the
//! log never shows it.
//!
//! The workspace lives beside the database ([`workspace_for`]). The engine
//! saves each change of a successful tool call there as a snapshot, so the
//! files survive a restart. [`crate::workspace_blobs`] opens the store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::{AgentHarness, AgentProfile, Tool};
#[cfg(feature = "api")]
use littleguy_core::ApiConfig;
#[cfg(feature = "google")]
use littleguy_core::GoogleConfig;
use littleguy_core::{McpServer, ToolsConfig};
#[cfg(feature = "google")]
use littleguy_tools::google::GoogleApi;
#[cfg(feature = "mcp")]
use littleguy_tools::mcp::Vars;
use littleguy_tools::{FetchLog, file_tools};
#[cfg(feature = "web")]
use littleguy_tools::{FetchTool, SearchTool};

/// The methods of [`Tool`] that a wrapper passes to its `inner` tool as
/// they are (issue #473).
///
/// A wrapper that drops one of them makes the harness read its default. So
/// each wrapper of this crate expands this one list, and a new trait method
/// needs one edit here.
///
/// The list leaves out four groups:
///
/// - `execute`, `execute_effect`, `reconcile` and `compensate`. Each one
///   runs a call, so each wrapper keeps its own work around it.
/// - `confinement` and `builtin`. Each returns a sealed marker that binds
///   the concrete type. A forwarded marker grants nothing, so the default
///   `None` says the same.
///
/// `forward_tool!(but labels)` leaves out the labels, for a wrapper whose
/// result can hold the text of another tool.
macro_rules! forward_tool {
    () => {
        fn labels(&self) -> &[String] {
            self.inner.labels()
        }

        $crate::tools::forward_tool!(but labels);
    };
    (but labels) => {
        fn name(&self) -> &str {
            self.inner.name()
        }

        fn description(&self) -> &str {
            self.inner.description()
        }

        fn input_schema(&self) -> serde_json::Value {
            self.inner.input_schema()
        }

        fn effect(&self) -> autumn_harvest_agent::ToolEffect {
            self.inner.effect()
        }

        fn interruptible(&self) -> bool {
            self.inner.interruptible()
        }

        fn uses_workspace(&self) -> bool {
            self.inner.uses_workspace()
        }

        fn reversibility(&self) -> autumn_harvest_agent::reversibility::Reversibility {
            self.inner.reversibility()
        }

        fn idempotent(&self) -> bool {
            self.inner.idempotent()
        }

        fn retriable(&self) -> bool {
            self.inner.retriable()
        }

        fn reconciles(&self) -> bool {
            self.inner.reconciles()
        }

        fn key_placement(&self) -> Option<autumn_harvest_agent::reversibility::KeyPlacement> {
            self.inner.key_placement()
        }

        fn compensates(&self) -> bool {
            self.inner.compensates()
        }

        fn captures(&self) -> bool {
            self.inner.captures()
        }

        fn classify<'a>(
            &'a self,
            input: serde_json::Value,
            ctx: &'a autumn_harvest_agent::ToolContext,
        ) -> autumn_harvest_agent::BoxFuture<
            'a,
            Result<
                autumn_harvest_agent::reversibility::Classified,
                autumn_harvest_agent::AgentError,
            >,
        > {
            self.inner.classify(input, ctx)
        }

        fn discards_before_image(&self) -> bool {
            self.inner.discards_before_image()
        }

        fn discard_before_image<'a>(
            &'a self,
            copy: &'a autumn_harvest_agent::reversibility::RemoteCopy,
            ctx: &'a autumn_harvest_agent::ToolContext,
        ) -> autumn_harvest_agent::BoxFuture<'a, Result<(), autumn_harvest_agent::AgentError>> {
            self.inner.discard_before_image(copy, ctx)
        }

        fn fence(&self) -> autumn_harvest_agent::reversibility::Fence {
            self.inner.fence()
        }

        fn fence_case(
            &self,
        ) -> Option<autumn_harvest_agent::reversibility::conformance::FenceCase> {
            self.inner.fence_case()
        }
    };
}

pub(crate) use forward_tool;

/// The variable that holds the Brave Search API key.
pub const SEARCH_KEY_ENV: &str = "LG_BRAVE_API_KEY";

/// The folder of the workspace snapshots of [`HOME_DB`], beside it. Before
/// issue #678 it was the folder of each database there.
pub const WORKSPACE_DIR: &str = "workspace";

/// The default name of a database.
const HOME_DB: &str = "lg.db";

/// The end of the workspace folder of each database with another name.
const OWN_WORKSPACE_END: &str = ".workspace";

/// The workspace folder of the database `db`, beside it: `workspace` for
/// `lg.db`, and `<name>.workspace` for each other name.
///
/// The snapshots of two databases have the same scope, and the engine
/// deletes each older snapshot of a scope. So no two databases share a
/// folder (ADR `each-database-has-its-own-workspace`).
#[must_use]
pub fn workspace_for(db: &Path) -> PathBuf {
    let name = match db.file_name() {
        Some(name) if name != HOME_DB => {
            let mut own = name.to_owned();
            own.push(OWN_WORKSPACE_END);
            own
        }
        _ => WORKSPACE_DIR.into(),
    };
    db.parent().unwrap_or_else(|| Path::new(".")).join(name)
}

/// The folder that keeps the other snapshots of generation `generation`,
/// beside the workspace `folder`.
#[must_use]
pub fn workspace_aside(folder: &Path, generation: u64) -> PathBuf {
    let mut name = folder
        .file_name()
        .map_or_else(|| WORKSPACE_DIR.into(), std::ffi::OsStr::to_owned);
    name.push(format!(".before-{generation:016x}"));
    folder.with_file_name(name)
}

/// Whether `name` is a name that [`workspace_for`] or [`workspace_aside`]
/// gives.
fn is_workspace_name(name: &str) -> bool {
    let name = name
        .rsplit_once(".before-")
        .filter(|(_, tag)| tag.len() == 16 && tag.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map_or(name, |(folder, _)| folder);
    name == WORKSPACE_DIR || name.ends_with(OWN_WORKSPACE_END)
}

/// Each workspace folder of a database in the folder of `db`, with the
/// folders that keep older snapshots, by name.
///
/// # Errors
///
/// Returns an error when the folder cannot be read.
pub fn workspaces_beside(db: &Path) -> std::io::Result<Vec<PathBuf>> {
    let home = db
        .parent()
        .filter(|home| !home.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(home)? {
        let entry = entry?;
        if is_workspace_name(&entry.file_name().to_string_lossy()) && entry.path().is_dir() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// The search key of `keys`, when it is set and not empty.
#[must_use]
pub fn search_key(keys: &crate::house_keys::HouseKeys) -> Option<String> {
    keys.get(SEARCH_KEY_ENV)
        .filter(|key| !key.trim().is_empty())
}

/// The file of the last tool list of each MCP server, beside the database.
#[cfg(feature = "mcp")]
pub const MCP_TOOLS_FILE: &str = "mcp-tools.json";

/// Opens each MCP server of the config and returns its tools. `vars`
/// reads each variable that a server names (ADR 0040). A server that fails
/// keeps the tools of its last list, which [`MCP_TOOLS_FILE`] beside `db`
/// holds (ADR `a-late-mcp-server-keeps-its-tools`). With no last list it
/// gives no tools. The log says why in both cases. The daemon still starts,
/// so one broken server does not take the assistant down.
/// Each call carries the fields of `meta` in its `_meta` (ADR
/// `lessons-prove-their-gain`).
#[cfg(feature = "mcp")]
pub async fn mcp_tools(
    servers: &[McpServer],
    vars: Vars,
    meta: &littleguy_core::mcp_meta::McpMeta,
    db: &Path,
) -> Vec<Arc<dyn Tool>> {
    if servers.is_empty() {
        return Vec::new();
    }
    let file = db
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(MCP_TOOLS_FILE);
    let mut known = known_listings(&file);
    let before = known.clone();
    let found = littleguy_tools::mcp::connect_known(servers, &vars, meta, &mut known).await;
    if known != before
        && let Err(error) = save_listings(&file, &known)
    {
        tracing::warn!(error = %format!("{error:#}"), "the tool lists of the MCP servers did not save");
    }
    for (id, error) in &found.remembered {
        tracing::warn!(server = %id, %error, "an MCP server keeps the tools of its last list");
    }
    for (id, error) in &found.failed {
        tracing::warn!(server = %id, %error, "an MCP server gives no tools");
    }
    for note in &found.skipped {
        tracing::warn!("{note}");
    }
    found.tools
}

/// The tool lists in `file`. A file that does not read counts as none, since
/// the next good start writes it again.
#[cfg(feature = "mcp")]
fn known_listings(file: &Path) -> littleguy_tools::mcp::Listings {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "the tool lists of the MCP servers do not read");
            }
            return littleguy_tools::mcp::Listings::default();
        }
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        tracing::warn!(%error, "the tool lists of the MCP servers do not read");
        littleguy_tools::mcp::Listings::default()
    })
}

/// Writes `known` to `file`.
#[cfg(feature = "mcp")]
fn save_listings(file: &Path, known: &littleguy_tools::mcp::Listings) -> anyhow::Result<()> {
    crate::pairs::write_atomic(file, &serde_json::to_vec(known)?)
}

/// The tools of the MCP servers. This build has no MCP client, so there
/// are none. A config with servers fails at start
/// ([`crate::features::check`]).
#[cfg(not(feature = "mcp"))]
pub fn mcp_tools(
    _servers: &[McpServer],
    _vars: crate::house_keys::Env,
    _meta: &littleguy_core::mcp_meta::McpMeta,
    _db: &Path,
) -> std::future::Ready<Vec<Arc<dyn Tool>>> {
    std::future::ready(Vec::new())
}

/// The Gmail and Calendar tools of `config` on `api`. A config with a
/// `[google]` section but no API, which only a test builds, gets none.
#[cfg(feature = "google")]
pub fn google_tools(
    config: Option<&GoogleConfig>,
    api: Option<Arc<dyn GoogleApi>>,
    reaches: &Arc<dyn littleguy_tools::Reaches>,
) -> Vec<Arc<dyn Tool>> {
    match (config, api) {
        (Some(config), Some(api)) => {
            littleguy_tools::google::google_tools(&api, reaches, config.mail, config.calendar)
        }
        (Some(_), None) => {
            tracing::warn!("the Google tools are off: San Mateo did not start");
            Vec::new()
        }
        (None, _) => Vec::new(),
    }
}

/// The API of the providers and what the tools say about each
/// integration. San Mateo gives it at start (ADR 0031).
#[cfg(feature = "api")]
pub type ApiLink = (
    Arc<dyn littleguy_tools::api::ProviderApi>,
    Vec<littleguy_tools::api::ApiIntegration>,
);

/// `api_get` and `api_send` of `config` on `link`, for the integrations
/// that `config` names. A config with an `[api]` section but no link, which
/// only a test builds, gets none.
#[cfg(feature = "api")]
pub fn api_tools(
    config: Option<&ApiConfig>,
    link: Option<&ApiLink>,
    reaches: &Arc<dyn littleguy_tools::Reaches>,
) -> Vec<Arc<dyn Tool>> {
    match (config, link) {
        (Some(config), Some((api, integrations))) => {
            let named: Vec<_> = integrations
                .iter()
                .filter(|i| config.integrations.contains(&i.key))
                .cloned()
                .collect();
            littleguy_tools::api::api_tools(api, reaches, &named, config.max_chars)
        }
        (Some(_), None) => {
            tracing::warn!("the API tools are off: San Mateo did not start");
            Vec::new()
        }
        (None, _) => Vec::new(),
    }
}

/// The web tools that `config` turns on. Web search needs `search_key`.
/// `web_fetch` reports each page to `fetch_log` (ADR 0063).
#[cfg(feature = "web")]
fn web_tools(
    config: &ToolsConfig,
    search_key: Option<&str>,
    fetch_log: Option<Arc<dyn FetchLog>>,
) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    if config.web_fetch {
        let fetch = FetchTool::new(config.fetch_max_chars);
        let fetch = match fetch_log {
            Some(log) => fetch.log(log),
            None => fetch,
        };
        tools.push(Arc::new(fetch));
    }
    match (config.web_search, search_key) {
        (true, Some(key)) => tools.push(Arc::new(SearchTool::new(key))),
        (true, None) => {
            tracing::info!(
                "web search is off: seal {SEARCH_KEY_ENV} with `lg keys set` to turn it on"
            );
        }
        (false, _) => {}
    }
    tools
}

/// The tools that `config` turns on, and the workspace store they need.
#[derive(Debug, Default)]
pub struct Tools {
    list: Vec<Arc<dyn Tool>>,
    workspace: Option<PathBuf>,
    /// The codecs of the workspace snapshots.
    codecs: PayloadCodecs,
    hold: Arc<crate::workspace_blobs::Hold>,
    /// Follows the workspace for the source runs of `sweep` (ADR 0044).
    #[cfg(feature = "research")]
    newest: Option<Arc<crate::workspace_blobs::Newest>>,
    /// The tools behind the meta tools (ADR `tools-behind-a-catalog`).
    #[cfg(feature = "catalog")]
    catalog: Option<Arc<crate::catalog::Catalog>>,
    /// The rules of the repositories that the tools work on (ADR
    /// `a-repository-brings-its-rules`).
    #[cfg(feature = "house-rules")]
    house_rules: Option<Arc<crate::projects::house_rules::HouseRules>>,
    /// The reflexes of the config. The policy tells them which skills a run
    /// loads.
    #[cfg(feature = "reflexes")]
    reflexes: Option<Arc<crate::reflexes::Book>>,
}

impl Tools {
    /// The tools of `config`. The workspace lives beside `db`. Web search
    /// needs `search_key`, and `web_fetch` reports each page to
    /// `fetch_log`. The run log tools read the memory store too, so the
    /// daemon adds them with the own tools of the assistant.
    #[must_use]
    pub fn new(
        config: &ToolsConfig,
        db: &Path,
        search_key: Option<&str>,
        fetch_log: Option<Arc<dyn FetchLog>>,
    ) -> Self {
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        #[cfg(feature = "web")]
        tools.extend(web_tools(config, search_key, fetch_log));
        #[cfg(not(feature = "web"))]
        let _ = (search_key, fetch_log);
        if config.files {
            tools.extend(file_tools());
            // A note is no use when its path is forgotten.
            #[cfg(feature = "search-notes")]
            tools.push(littleguy_tools::search_notes_tool());
            // Code is found by a line, not by a path (issue #75).
            #[cfg(feature = "grep-files")]
            tools.push(littleguy_tools::grep_files_tool());
        }
        Self {
            list: tools,
            workspace: config.files.then(|| workspace_for(db)),
            codecs: PayloadCodecs::default(),
            hold: Arc::default(),
            #[cfg(feature = "research")]
            newest: None,
            #[cfg(feature = "catalog")]
            catalog: None,
            #[cfg(feature = "house-rules")]
            house_rules: None,
            #[cfg(feature = "reflexes")]
            reflexes: None,
        }
    }

    /// Lets the model stack tell `rules` what each request holds.
    #[cfg(feature = "house-rules")]
    #[must_use]
    pub fn with_house_rules(
        mut self,
        rules: Arc<crate::projects::house_rules::HouseRules>,
    ) -> Self {
        self.house_rules = Some(rules);
        self
    }

    /// The rules of the repositories, when the agent has projects.
    #[cfg(feature = "house-rules")]
    #[must_use]
    pub fn house_rules(&self) -> Option<Arc<crate::projects::house_rules::HouseRules>> {
        self.house_rules.clone()
    }

    /// Encodes each workspace snapshot with `codecs`. Without this call, the
    /// snapshots are plain text.
    #[must_use]
    pub fn workspace_codecs(mut self, codecs: PayloadCodecs) -> Self {
        self.codecs = codecs;
        self
    }

    /// Lets `hold` stop each write of a workspace file.
    #[must_use]
    pub fn workspace_hold(mut self, hold: Arc<crate::workspace_blobs::Hold>) -> Self {
        self.hold = hold;
        self
    }

    /// Adds `extra`, such as the tools of the MCP servers.
    #[must_use]
    pub fn with(mut self, extra: impl IntoIterator<Item = Arc<dyn Tool>>) -> Self {
        self.list.extend(extra);
        self
    }

    /// Each tool, as `wrap` returns it.
    #[cfg(feature = "subthreads")]
    #[must_use]
    pub fn mapped(mut self, wrap: impl FnMut(Arc<dyn Tool>) -> Arc<dyn Tool>) -> Self {
        self.list = self.list.into_iter().map(wrap).collect();
        self
    }

    /// The tools, with each tool that is not core behind the meta tools,
    /// when `config` turns the catalog on (ADR `tools-behind-a-catalog`).
    /// The meta tools join even with no tool to hide. So the first tool of
    /// a new MCP server joins the catalog, and the tools that the provider
    /// sees stay the same.
    #[cfg(feature = "catalog")]
    #[must_use]
    pub fn catalogued(mut self, config: &ToolsConfig) -> Self {
        if !config.catalog_on() {
            return self;
        }
        let unmatched = crate::catalog::unmatched(&self.list, &config.catalog_keep);
        if !unmatched.is_empty() {
            tracing::warn!(names = ?unmatched, "[tools] catalog_keep names no tool");
        }
        let catalog = crate::catalog::Catalog::new(&self.list, &config.catalog_keep);
        if catalog.is_empty() {
            tracing::info!("the catalog has no tool yet: the meta tools wait for one");
        } else {
            tracing::info!(tools = ?catalog.names(), "the catalog tools");
        }
        let catalog = Arc::new(catalog);
        self.list.extend(crate::catalog::tools(&catalog));
        self.catalog = Some(catalog);
        self
    }

    /// Each tool, with its provider calls under the goal of its run in
    /// `goals` (ADR `a-provider-call-says-why`).
    #[cfg(any(feature = "google", feature = "api"))]
    #[must_use]
    pub fn purposed(mut self, goals: &Arc<crate::purpose::Goals>) -> Self {
        self.list = self
            .list
            .into_iter()
            .map(|tool| crate::purpose::Purposed::wrap(tool, goals))
            .collect();
        self
    }

    /// Each tool, with the reflexes of `book` that can answer it (ADR
    /// `a-reflex-answers-a-move`).
    #[cfg(feature = "reflexes")]
    #[must_use]
    pub fn reflexed(mut self, book: Option<&Arc<crate::reflexes::Book>>) -> Self {
        if let Some(book) = book {
            self.list = self.list.into_iter().map(|tool| book.wrap(tool)).collect();
            self.reflexes = Some(Arc::clone(book));
        }
        self
    }

    /// The reflexes of the config, when it has some.
    #[cfg(feature = "reflexes")]
    #[must_use]
    pub fn reflexes(&self) -> Option<Arc<crate::reflexes::Book>> {
        self.reflexes.clone()
    }

    /// The catalog of the meta tools, when the catalog is on.
    #[cfg(feature = "catalog")]
    #[must_use]
    pub fn catalog(&self) -> Option<Arc<crate::catalog::Catalog>> {
        self.catalog.clone()
    }

    /// Each tool, behind the refusal of a placeholder that the model copied
    /// from a masked call (ADR `old-tool-results-are-masked`).
    #[cfg(feature = "masking")]
    #[must_use]
    pub fn uncopied(mut self) -> Self {
        self.list = self
            .list
            .into_iter()
            .map(crate::uncopied::Uncopied::wrap)
            .collect();
        self
    }

    /// Each tool, with its calls recorded in `traces` (ADR 0028).
    #[cfg(feature = "self-debug")]
    #[must_use]
    pub fn traced(mut self, traces: &Arc<crate::trace::Traces>) -> Self {
        self.list = self
            .list
            .into_iter()
            .map(|tool| crate::trace::Traced::wrap(tool, traces))
            .collect();
        self
    }

    /// Each tool, with each call sent to the live taps for an editor or a
    /// chat page (ADR `the-chat-says-what-it-does`).
    #[must_use]
    pub fn watched(mut self, live: &Arc<crate::daemon::live::Live>) -> Self {
        self.list = self
            .list
            .into_iter()
            .map(|tool| crate::watched::Watched::wrap(tool, live))
            .collect();
        self
    }

    /// Each tool, with a span and metrics for each call (ADR
    /// `opentelemetry`).
    #[must_use]
    pub fn spanned(mut self) -> Self {
        self.list = self
            .list
            .into_iter()
            .map(crate::telemetry::SpannedTool::wrap)
            .collect();
        self
    }

    /// The tools, in order.
    #[must_use]
    pub fn all(&self) -> &[Arc<dyn Tool>] {
        &self.list
    }

    /// The names of the tools, in order.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.list.iter().map(|tool| tool.name()).collect()
    }

    /// Lets each source run of `sweep` read a copy of the workspace of
    /// `assistant`, because the engine gives such a run no workspace (ADR
    /// 0044).
    #[cfg(feature = "research")]
    #[must_use]
    pub fn read_by_sources(mut self, assistant: &autumn_harvest_agent::AgentId) -> Self {
        let Some(root) = self.workspace.clone() else {
            return self;
        };
        let newest = Arc::new(crate::workspace_blobs::Newest::default());
        let files = crate::source_files::Files::new(
            root,
            self.codecs.clone(),
            autumn_harvest_agent::WorkspaceMount::agent_scope(assistant.as_str()),
            Arc::clone(&newest),
        );
        self.list = self
            .list
            .into_iter()
            .map(|tool| crate::source_files::SourceFiles::wrap(tool, &files))
            .collect();
        self.newest = Some(newest);
        self
    }

    /// The workspace store under `root`.
    fn store(&self, root: PathBuf) -> autumn_harvest_agent::WorkspaceStore {
        let codecs = self.codecs.clone();
        #[cfg(feature = "research")]
        if let Some(newest) = &self.newest {
            return crate::workspace_blobs::followed(root, codecs, Arc::clone(newest));
        }
        crate::workspace_blobs::store(root, codecs)
    }

    /// Gives the harness the tools and the workspace store, and the
    /// profile a workspace.
    #[must_use]
    pub fn apply(
        self,
        harness: AgentHarness,
        profile: AgentProfile,
    ) -> (AgentHarness, AgentProfile) {
        let store = self.workspace.clone().map(|root| {
            let hold = Arc::clone(&self.hold);
            crate::workspace_blobs::holdable(&self.store(root), self.codecs.clone(), hold)
        });
        let harness = harness.tools(self.list);
        match store {
            Some(store) => (harness.workspace(store), profile.workspace()),
            None => (harness, profile),
        }
    }
}

#[cfg(test)]
mod forward_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_picks_the_tools() {
        let db = Path::new("/var/lg/lg.db");
        let all = Tools::new(&ToolsConfig::default(), db, Some("k"), None);
        let web: &[&str] = if cfg!(feature = "web") {
            &["web_fetch", "web_search"]
        } else {
            &[]
        };
        let mut files = vec!["read_file", "write_file", "list_files", "delete_file"];
        if cfg!(feature = "search-notes") {
            files.push("search_notes");
        }
        if cfg!(feature = "grep-files") {
            files.push("grep_files");
        }
        let expected: Vec<&str> = web.iter().copied().chain(files).collect();
        assert_eq!(all.names(), expected);
        assert_eq!(
            all.workspace.as_deref(),
            Some(Path::new("/var/lg/workspace"))
        );

        // Without a key there is no search.
        let keyless = Tools::new(&ToolsConfig::default(), db, None, None);
        assert!(!keyless.names().contains(&"web_search"));

        let none = ToolsConfig {
            web_fetch: false,
            web_search: false,
            files: false,
            runs: false,
            ..ToolsConfig::default()
        };
        let empty = Tools::new(&none, db, Some("k"), None);
        assert_eq!(empty.names().len(), 0);
        assert_eq!(empty.workspace, None);
    }

    /// When each tool is kept, the catalog is empty. The meta tools still
    /// join the list, so a later tool changes no tool that the provider
    /// sees.
    #[cfg(feature = "catalog")]
    #[test]
    fn a_list_with_each_tool_kept_still_gets_the_meta_tools() {
        let mut config = ToolsConfig::default();
        let tools = Tools::new(&config, Path::new("/var/lg/lg.db"), None, None);
        config.catalog_keep = tools.names().iter().map(ToString::to_string).collect();
        let before = tools.names().len();
        let tools = tools.catalogued(&config);
        assert_eq!(tools.names().len(), before + 3);
        assert!(tools.catalog().is_some_and(|catalog| catalog.is_empty()));
        for meta in littleguy_core::catalog::META_TOOLS {
            assert!(tools.names().contains(&meta), "{meta}");
        }
    }

    /// A new tool, such as one of a new MCP server, joins the catalog. The
    /// tools that the provider sees stay byte for byte the same, from the
    /// first tool of the catalog on (ADR `tools-behind-a-catalog`).
    #[cfg(feature = "catalog")]
    #[test]
    fn a_new_tool_changes_no_tool_that_the_provider_sees() {
        use autumn_harvest_agent::{ChatRequest, FnTool};
        let mcp = |name: &str| -> Arc<dyn Tool> {
            Arc::new(FnTool::new(
                name,
                "A tool of a new server.",
                serde_json::json!({"type": "object"}),
                |_| async { Ok(serde_json::json!("done")) },
            ))
        };
        let mut config = ToolsConfig::default();
        let base = Tools::new(&config, Path::new("/var/lg/lg.db"), None, None);
        config.catalog_keep = base.names().iter().map(ToString::to_string).collect();
        let sent = |extra: Vec<Arc<dyn Tool>>| {
            let tools = Tools::new(
                &ToolsConfig::default(),
                Path::new("/var/lg/lg.db"),
                None,
                None,
            )
            .with(extra)
            .catalogued(&config);
            let request = ChatRequest {
                messages: Vec::new(),
                tools: tools.all().iter().map(|tool| tool.definition()).collect(),
                max_tokens: None,
                temperature: None,
                draw: None,
            };
            let catalog = tools.catalog().unwrap_or_default();
            crate::catalog::shown(&request, &catalog).map_or(request.tools, |seen| seen.tools)
        };
        let none = sent(Vec::new());
        assert_eq!(sent(vec![mcp("fleet__fleet_chat")]), none);
        assert_eq!(
            sent(vec![mcp("fleet__fleet_chat"), mcp("mail__send")]),
            none
        );
    }

    #[cfg(not(feature = "mcp"))]
    #[tokio::test]
    async fn without_mcp_there_are_no_mcp_tools() {
        assert!(
            mcp_tools(
                &[],
                crate::house_keys::process_env(),
                &littleguy_core::mcp_meta::McpMeta::default(),
                Path::new("/nonexistent/lg.db")
            )
            .await
            .is_empty()
        );
    }

    #[test]
    fn a_bare_database_name_keeps_the_workspace_beside_it() {
        assert_eq!(workspace_for(Path::new("lg.db")), Path::new("workspace"));
        assert_eq!(
            workspace_for(Path::new("one.db")),
            Path::new("one.db.workspace")
        );
    }

    #[test]
    fn no_two_databases_of_a_folder_share_a_workspace() {
        let names = ["lg.db", "lg", "one.db", "one", "one.sqlite", "workspace"];
        let folders: std::collections::BTreeSet<_> = names
            .iter()
            .map(|name| workspace_for(&Path::new("/d").join(name)))
            .collect();
        assert_eq!(folders.len(), names.len(), "{folders:?}");
    }

    #[test]
    fn the_workspaces_of_a_folder_are_found_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("one.db");
        let own = workspace_for(&db);
        let shared = dir.path().join(WORKSPACE_DIR);
        let aside = workspace_aside(&shared, 7);
        for folder in [&own, &shared, &aside] {
            std::fs::create_dir(folder).unwrap();
        }
        for other in ["workspace.old", "workspaces", "skills", "a.before-1"] {
            std::fs::create_dir(dir.path().join(other)).unwrap();
        }
        std::fs::write(dir.path().join("two.db.workspace"), "a file").unwrap();
        assert_eq!(workspaces_beside(&db).unwrap(), [own, shared, aside]);
    }

    #[cfg(feature = "mcp")]
    #[tokio::test]
    async fn a_broken_mcp_server_gives_no_tools() {
        assert!(
            mcp_tools(
                &[],
                crate::house_keys::process_env(),
                &littleguy_core::mcp_meta::McpMeta::default(),
                Path::new("/nonexistent/lg.db")
            )
            .await
            .is_empty()
        );
        let broken = McpServer {
            id: String::from("gone"),
            transport: littleguy_core::McpTransport::Stdio {
                command: String::from("/nonexistent/lg-mcp"),
                args: Vec::new(),
                env: Vec::new(),
            },
            labels: Vec::new(),
            effect: autumn_harvest_agent::ToolEffect::External,
            tools: None,
            timeout_secs: 5,
        };
        assert!(
            mcp_tools(
                &[broken],
                crate::house_keys::process_env(),
                &littleguy_core::mcp_meta::McpMeta::default(),
                Path::new("/nonexistent/lg.db")
            )
            .await
            .is_empty()
        );
    }

    #[cfg(all(feature = "mcp", feature = "web"))]
    #[tokio::test]
    async fn mcp_tools_join_the_others() {
        let server = littleguy_tools::testing::serve_http(None).await.unwrap();
        let web = McpServer {
            id: String::from("web"),
            transport: littleguy_core::McpTransport::Http {
                url: server.url.clone(),
                bearer_env: None,
            },
            labels: Vec::new(),
            effect: autumn_harvest_agent::ToolEffect::ReadOnly,
            tools: Some(vec![String::from("echo"), String::from("gone")]),
            timeout_secs: 5,
        };
        let mcp = mcp_tools(
            &[web],
            crate::house_keys::process_env(),
            &littleguy_core::mcp_meta::McpMeta::default(),
            Path::new("/nonexistent/lg.db"),
        )
        .await;
        let config = ToolsConfig {
            web_search: false,
            files: false,
            runs: false,
            ..ToolsConfig::default()
        };
        let tools = Tools::new(&config, Path::new("/var/lg/lg.db"), None, None).with(mcp);
        assert_eq!(tools.names(), ["web_fetch", "web__echo"]);
        assert_eq!(tools.all().len(), 2);
    }

    /// A restart while the server sleeps gives the tools of the last start.
    /// A broken file counts as no list.
    #[cfg(feature = "mcp")]
    #[tokio::test]
    async fn a_restart_keeps_the_tools_of_a_server_that_is_down() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let file = dir.path().join(MCP_TOOLS_FILE);
        let server = littleguy_tools::testing::serve_http(None).await.unwrap();
        let web = McpServer {
            id: String::from("web"),
            transport: littleguy_core::McpTransport::Http {
                url: server.url.clone(),
                bearer_env: None,
            },
            labels: Vec::new(),
            effect: autumn_harvest_agent::ToolEffect::ReadOnly,
            tools: None,
            timeout_secs: 5,
        };
        let start = || async {
            let tools = mcp_tools(
                std::slice::from_ref(&web),
                crate::house_keys::process_env(),
                &littleguy_core::mcp_meta::McpMeta::default(),
                &db,
            )
            .await;
            tools
                .iter()
                .map(|tool| tool.name().to_owned())
                .collect::<Vec<_>>()
        };
        std::fs::write(&file, "{ half").unwrap();
        let first = start().await;
        assert!(first.contains(&String::from("web__echo")), "{first:?}");
        drop(server);
        assert_eq!(start().await, first);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(start().await, Vec::<String>::new());
    }
}
