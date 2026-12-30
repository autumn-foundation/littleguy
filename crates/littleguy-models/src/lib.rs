//! The models that littleguy can talk to.
//!
//! Each model implements [`AgentModel`](autumn_harvest_agent::AgentModel).
//!
//! - [`OfflineModel`] needs no key and no network, so the daemon and its
//!   tests run anywhere.
//! - `ClaudeModel` talks to Claude over the Messages API. Feature
//!   `claude`.
//! - `OpenAiModel` talks to OpenAI, OpenRouter, or any server that speaks
//!   the Chat Completions API. Feature `openai`.
//! - `OpenAiEmbedder` embeds texts over the embeddings API of the same
//!   servers, for the memory search (ADR 0047). Feature `openai`.
//! - `JevGate` asks the Jev decision model which context fits a message
//!   (ADR `a-gate-picks-the-context`). Feature `jev`.

#[cfg(feature = "batch")]
pub mod batch;
#[cfg(feature = "chatgpt-plan")]
pub mod chatgpt_plan;
#[cfg(feature = "claude")]
pub mod claude;
#[cfg(feature = "openai")]
pub mod embeddings;
#[cfg(any(feature = "claude", feature = "openai"))]
mod empty_turn;
#[cfg(any(feature = "claude", feature = "openai", feature = "jev"))]
mod http;
#[cfg(feature = "jev")]
pub mod jev;
pub mod offline;
#[cfg(feature = "openai")]
pub mod openai;
pub mod prefix;
pub mod price;
pub mod reasoning;
#[cfg(any(feature = "claude", feature = "openai"))]
mod recent;
#[cfg(feature = "claude")]
mod turn_store;
pub mod windows;

#[cfg(feature = "batch")]
pub use batch::{BatchModel, Pace};
#[cfg(feature = "claude")]
pub use claude::ClaudeModel;
#[cfg(feature = "openai")]
pub use embeddings::OpenAiEmbedder;
#[cfg(feature = "jev")]
pub use jev::JevGate;
pub use offline::OfflineModel;
#[cfg(feature = "openai")]
pub use openai::{CacheMarks, OpenAiModel, Provider};
pub use prefix::CacheTtl;
pub use reasoning::Reasoning;
