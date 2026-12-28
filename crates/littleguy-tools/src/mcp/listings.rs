//! The last tool list of each MCP server.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use littleguy_core::{McpServer, McpTransport};
use rmcp::model::Tool;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The last tool list of each server, by its id. The daemon keeps it in a
/// file, so a start does not depend on a server that sleeps.
///
/// It holds what the server said and no choice of the owner. The labels,
/// the effect and the kept tools come from the config at each open.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Listings(BTreeMap<String, Listing>);

/// The last tool list of one server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Listing {
    /// The [`address`] of the server that gave the list.
    address: String,
    tools: Vec<Tool>,
}

impl Listings {
    /// The last list of `server`, or `None` when it never listed at its
    /// address.
    #[must_use]
    pub fn get(&self, server: &McpServer) -> Option<&[Tool]> {
        self.0
            .get(&server.id)
            .filter(|listing| listing.address == address(&server.transport))
            .map(|listing| listing.tools.as_slice())
    }

    /// Keeps `tools` as the last list of `server`.
    pub(super) fn put(&mut self, server: &McpServer, tools: Vec<Tool>) {
        let address = address(&server.transport);
        self.0.insert(server.id.clone(), Listing { address, tools });
    }

    /// Drops the list of each server that is not in `servers`, or that moved
    /// to another address.
    pub(super) fn keep(&mut self, servers: &[McpServer]) {
        self.0.retain(|id, listing| {
            servers
                .iter()
                .any(|s| s.id == *id && address(&s.transport) == listing.address)
        });
    }
}

/// A digest of where `transport` reaches its server. A URL or an argument
/// can hold a secret, so the file never holds the text itself.
fn address(transport: &McpTransport) -> String {
    let mut hash = Sha256::new();
    let mut add = |part: &str| {
        // The length keeps `a b` and `ab` apart.
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    };
    match transport {
        McpTransport::Stdio { command, args, .. } => {
            add("stdio");
            add(command);
            for arg in args {
                add(arg);
            }
        }
        McpTransport::Http { url, .. } => {
            add("http");
            add(url);
        }
    }
    hash.finalize()
        .iter()
        .fold(String::new(), |mut text, byte| {
            // A write to a `String` never fails.
            let _ = write!(text, "{byte:02x}");
            text
        })
}
