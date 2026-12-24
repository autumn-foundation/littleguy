//! The tools of the littleguy assistant.
//!
//! - [`FetchTool`] reads one web page as text. It resolves the host first
//!   and refuses an address that is not public, so a page or a model cannot
//!   aim it at the router, a metadata service or a local daemon.
//!   It flags a page that a script builds in the browser ([`thin`]).
//! - [`SearchTool`] asks the Brave Search API for web results.
//! - [`file_tools`] read and write the files of the persistent workspace of
//!   the agent.
//! - [`search_notes_tool`] finds the files of the workspace that hold some
//!   words, so the agent can find a file whose path it forgot.
//! - [`grep_files_tool`] finds the lines of the workspace that match a
//!   pattern, with their paths and line numbers, as `rg` does.
//! - [`mcp::connect`] turns the tools of each MCP server in the config into
//!   tools of the agent.
//! - [`google::google_tools`] read and send Gmail, and read and add Google
//!   Calendar events, through a token proxy.
//! - [`api::api_tools`] call the API of any connected provider through the
//!   same proxy.
//!
//! Feature `web` builds the fetch and search tools, feature `mcp` the MCP
//! tools, feature `google` the Google tools, feature `api` the API tools,
//! feature `search-notes` the word search and feature `grep-files` the line
//! search. All but `api` are on by default. The file tools are always on.
//!
//! The web tools read only, and label their results as untrusted input,
//! so flow rules can fence what follows them. The file tools change only
//! the private workspace of the agent.

#[cfg(feature = "api")]
pub mod api;
#[cfg(feature = "web")]
mod fetch;
mod files;
#[cfg(feature = "google")]
pub mod google;
#[cfg(feature = "grep-files")]
mod grep;
pub mod html;
#[cfg(feature = "mcp")]
pub mod mcp;
#[cfg(feature = "search-notes")]
mod notes;
#[cfg(feature = "web")]
mod search;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;
#[cfg(feature = "web")]
pub mod thin;

#[cfg(feature = "web")]
pub use fetch::{FetchTool, MAX_BODY_BYTES, MAX_REDIRECTS};
pub use files::{MAX_READ_CHARS, file_tools};
#[cfg(feature = "grep-files")]
pub use grep::{DEFAULT_GREP_MATCHES, grep_files_tool};
#[cfg(feature = "search-notes")]
pub use notes::{DEFAULT_MATCHES, Hit, limit_of, rank, search_notes_tool};
#[cfg(feature = "web")]
pub use search::{BRAVE_ENDPOINT, SearchTool};

use autumn_harvest_agent::{AgentError, ErrorKind};

/// Where `web_fetch` reports each page that it read (ADR 0063).
///
/// The daemon keeps a small log of hosts and thin pages, so the owner
/// learns how often a page needs a browser. A report never fails a fetch.
pub trait FetchLog: Send + Sync + std::fmt::Debug {
    /// Notes one page of `host`, with the reason when it came back thin.
    fn fetched(&self, host: &str, thin: Option<&'static str>);
}

/// Says how far the provider calls of a tool call may reach (ADR
/// `calls-through-a-grant`).
///
/// The daemon knows which runs a person watches, and which tools the owner
/// named for the other runs.
#[cfg(any(feature = "api", feature = "google"))]
pub trait Reaches: Send + Sync + std::fmt::Debug {
    /// The reach of a call of `tool` in the run `run_id`.
    fn reach(&self, run_id: &str, tool: &str) -> littleguy_core::grant_reach::Reach;
}

/// A tool failure that the model reads and can act on. It never retries.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The string field `name` of a tool input.
fn text_field<'a>(input: &'a serde_json::Value, name: &str) -> Result<&'a str, AgentError> {
    input
        .get(name)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| refuse(format!("the input needs a string `{name}`")))
}

/// The `limit` of `input`, or `default` when it gives none.
///
/// # Errors
///
/// Returns a `Tool` error when `limit` is not a whole number of at least 1.
#[cfg(any(feature = "search-notes", feature = "grep-files"))]
fn limit_or(input: &serde_json::Value, default: usize) -> Result<usize, AgentError> {
    let default = u32::try_from(default).unwrap_or(u32::MAX);
    littleguy_core::tool_args::count(input, "limit", default, u32::MAX)
        .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX))
        .map_err(refuse)
}

/// The first `max` characters of `text`, and whether it was longer.
fn clip(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (text[..end].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

/// A window of `text`: at most `max` characters from character `offset`.
/// Returns the window, whether more text follows it, and the length of
/// `text` in characters. An `offset` past the end gives an empty window
/// (issue #73).
fn window(text: &str, offset: usize, max: usize) -> (String, bool, usize) {
    let length = text.chars().count();
    let start = text
        .char_indices()
        .nth(offset)
        .map_or(text.len(), |(at, _)| at);
    let (shown, more) = clip(&text[start..], max);
    (shown, more, length)
}

/// The optional `offset` of `input`: a whole number of characters, 0 when
/// it is missing.
fn offset_field(input: &serde_json::Value) -> Result<usize, AgentError> {
    match input.get("offset") {
        None | Some(serde_json::Value::Null) => Ok(0),
        Some(value) => littleguy_core::tool_args::whole_u64(value)
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or_else(|| refuse("`offset` must be a whole number of characters, from 0")),
    }
}

/// The schema of an `offset` field.
fn offset_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "integer",
        "minimum": 0,
        "description": "Where to start, in characters from the start. Leave it out to start at 0. \
                        `length` is the whole size in characters. When `offset` plus the \
                        characters of the `text` you got is less than `length`, call again from \
                        there to read on. Count what you got: a long result can reach you cut.",
    })
}

/// Installs the post-quantum TLS provider (issue #158). Reqwest panics
/// without a provider.
#[cfg(any(feature = "web", feature = "mcp"))]
fn tls() {
    littleguy_core::tls::install_default();
}

#[cfg(test)]
mod unit {
    use std::sync::Arc;

    use autumn_harvest_agent::Tool;

    use super::*;

    /// `tool` as the harness takes it.
    #[cfg(feature = "web")]
    fn shared(tool: impl Tool) -> Arc<dyn Tool> {
        Arc::new(tool)
    }

    /// Each tool of this crate says whether a call that a restart starts
    /// again may run again (issue #474). A new tool picks a row.
    #[test]
    fn each_tool_says_whether_a_repeat_changes_nothing() {
        let tools: Vec<Arc<dyn Tool>> = file_tools()
            .into_iter()
            .chain([
                #[cfg(feature = "grep-files")]
                grep_files_tool(),
                #[cfg(feature = "search-notes")]
                search_notes_tool(),
                #[cfg(feature = "web")]
                shared(SearchTool::new("k")),
                #[cfg(feature = "web")]
                shared(FetchTool::new(1_000)),
            ])
            .collect();
        let table: Vec<(&str, bool)> = tools
            .iter()
            .map(|tool| (tool.name(), tool.idempotent()))
            .collect();
        let want = [
            ("read_file", true),
            ("write_file", true),
            ("list_files", true),
            ("delete_file", true),
            #[cfg(feature = "grep-files")]
            ("grep_files", true),
            #[cfg(feature = "search-notes")]
            ("search_notes", true),
            #[cfg(feature = "web")]
            ("web_search", true),
            // A fetch logs its page again.
            #[cfg(feature = "web")]
            ("web_fetch", false),
        ];
        assert_eq!(table, want);
        for tool in &tools {
            assert!(!tool.retriable(), "{} is never retriable", tool.name());
        }
    }

    #[test]
    fn clip_cuts_on_a_character_boundary() {
        assert_eq!(clip("héllo", 2), (String::from("hé"), true));
        assert_eq!(clip("hé", 2), (String::from("hé"), false));
        assert_eq!(clip("", 0), (String::new(), false));
    }

    #[test]
    fn a_window_starts_at_its_offset_and_counts_characters() {
        assert_eq!(window("héllo", 1, 2), (String::from("él"), true, 5));
        assert_eq!(window("héllo", 3, 10), (String::from("lo"), false, 5));
        assert_eq!(window("héllo", 5, 10), (String::new(), false, 5));
        assert_eq!(window("héllo", 99, 10), (String::new(), false, 5));
        assert_eq!(window("", 0, 10), (String::new(), false, 0));
    }

    #[test]
    fn an_offset_is_a_whole_number_or_nothing() {
        assert_eq!(offset_field(&serde_json::json!({})).unwrap(), 0);
        assert_eq!(
            offset_field(&serde_json::json!({"offset": null})).unwrap(),
            0
        );
        assert_eq!(
            offset_field(&serde_json::json!({"offset": 12})).unwrap(),
            12
        );
        for bad in [
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!("3"),
        ] {
            let error = offset_field(&serde_json::json!({"offset": bad})).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Tool);
            assert!(error.to_string().contains("`offset`"), "{error}");
        }
    }

    #[test]
    fn a_missing_field_is_a_tool_error() {
        let error = text_field(&serde_json::json!({}), "url").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool);
        assert!(error.to_string().contains("`url`"));
    }
}

#[cfg(all(test, any(feature = "web", feature = "mcp")))]
mod pq_tls {
    /// A web or MCP tool offers a post-quantum key exchange first
    /// (issue #158).
    #[test]
    fn the_tools_install_the_post_quantum_provider() {
        super::tls();
        assert!(littleguy_core::tls::default_prefers_post_quantum());
    }
}
