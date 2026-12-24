//! The Elder Brain (ADR `the-elder-brain`): one warehouse of what the
//! assistants of an owner remember.
//!
//! zerg runs `lg-brain serve` on a Sprite of its own for each owner. A
//! build takes a short-lived link to the memory backup of each assistant.
//! It restores one backup at a time, keeps the live facts, and writes them
//! to one Parquet file for that assistant. `DuckDB` answers each query over
//! those files.
//!
//! The warehouse is a copy, never a source. It opens no running memory, and
//! no assistant wakes for a build.
//!
//! - [`fact`] reads one memory entry, and gives it the digest that two
//!   spellings of one fact share.
//! - [`warehouse`] writes and queries the Parquet files.
//! - [`fetch`] downloads a backup and checks it.
//! - [`builder`] runs a build, and records how each assistant did.
//! - [`web`] is the server.
//! - [`hold`] keeps the Sprite awake during a build.
//!
//! The warehouse holds no policy. Each query names the assistants that it
//! may read and the facts that the owner evicted. So a change of either
//! takes effect at the next query, with no build.

pub mod builder;
pub mod fact;
pub mod fetch;
pub mod hold;
pub mod warehouse;
pub mod web;
