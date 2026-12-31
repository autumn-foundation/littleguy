//! The Agent Client Protocol bridge of littleguy (ADR
//! `the-assistant-in-an-editor`).
//!
//! An editor such as Zed starts an agent as a command and speaks the Agent
//! Client Protocol (ACP) to it over stdin and stdout. This crate is that
//! agent. It runs no model and holds no store. It is a client of a running
//! assistant, as `lg chat` is, and it maps each ACP message onto the owner
//! requests of the assistant.
//!
//! The crate builds on Linux, macOS and Windows, because the bridge runs
//! where the editor runs. So it knows the assistant only through the
//! [`Daemon`] trait. `lg acp` gives it the socket of `lg serve`. With the
//! `zerg` feature, `lg-acp` gives it an agent on a Sprite through zerg.
//!
//! - [`rpc`] reads and writes JSON-RPC 2.0, one message per line.
//! - [`wire`] holds the lines of the littleguy protocol that the bridge
//!   sends and reads.
//! - [`bridge`] is the ACP agent.
//! - [`command_text`] is the text of a command in its permission.
//! - [`commands`] lists the slash commands of an editor.
//! - [`text`] holds the pure kernels: the prompt text, the tool titles and
//!   the answer that the stream missed.
//! - `load` (feature `load`) decides whether a thread of the editor
//!   reopens after a restart.

pub mod bridge;
pub mod command_text;
pub mod commands;
pub mod daemon;
pub mod files;
#[cfg(feature = "load")]
pub mod load;
pub mod rpc;
pub mod schema;
pub mod text;
pub mod wire;
#[cfg(feature = "zerg")]
pub mod zerg;

pub use bridge::Bridge;
pub use daemon::{Daemon, DaemonError};

/// The name that the bridge gives the editor.
pub const AGENT_NAME: &str = "littleguy";
