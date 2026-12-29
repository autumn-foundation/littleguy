//! The owner's side of held memory (ADR `outside-text-is-held-apart`):
//! list the writes that wait, keep one or drop one.
//!
//! A keep writes a memory block, so it runs in the daemon loop like any
//! other owner write. The listing reads beside the loop.

use anyhow::Result;
use littleguy_core::Config;
use littleguy_stores::SqliteStores;

use super::Daemon;
use crate::protocol::{Request, Response};

/// Why held memory is off in this daemon.
fn off() -> String {
    if crate::features::has("held-memory") {
        String::from("the memory is off: turn it on under [memory]")
    } else {
        crate::features::missing("held memory", "held-memory")
    }
}

/// The held entries that wait, oldest first, for the owner.
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(feature = "held-memory")]
pub(super) fn listing(config: &Config, stores: Option<&SqliteStores>) -> Result<Response> {
    let Some(stores) = stores.filter(|_| config.memory.enabled) else {
        return Ok(Response::Off { message: off() });
    };
    let entries = stores
        .held_waiting()?
        .iter()
        .map(|entry| crate::protocol::HeldItem {
            id: entry.id,
            block: entry.block.clone(),
            edit: entry.edit.name().to_owned(),
            old: entry.edit.old().map(str::to_owned),
            text: entry.edit.text().to_owned(),
            labels: entry.labels.clone(),
            source: entry.source.name().to_owned(),
            at_ms: entry.at_ms,
            digest: crate::held::digest(entry),
        })
        .collect();
    Ok(Response::MemoryHeld { entries })
}

/// A build without held memory holds nothing.
#[cfg(not(feature = "held-memory"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with held memory reads the store"
)]
pub(super) fn listing(_config: &Config, _stores: Option<&SqliteStores>) -> Result<Response> {
    Ok(Response::Off { message: off() })
}

/// How often the held writes that nobody answered expire.
const EXPIRE_EVERY: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);

impl Daemon {
    /// Ends each held write that waited [`littleguy_stores::held::EXPIRE_DAYS`]
    /// days, at most once an hour. A failure waits for the next hour.
    pub(super) fn expire_held(&mut self, now: jiff::Timestamp) {
        if self
            .held_expired_at
            .is_some_and(|at| now.duration_since(at) < EXPIRE_EVERY)
        {
            return;
        }
        self.held_expired_at = Some(now);
        if !cfg!(feature = "held-memory") || !self.kit.config.memory.enabled {
            return;
        }
        let stores = match self.kit.stores() {
            Ok(stores) => stores,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the held writes did not expire");
                return;
            }
        };
        match stores.expire_held(now.as_millisecond()) {
            Ok(ended) if !ended.is_empty() => {
                tracing::info!(
                    count = ended.len(),
                    "held memory writes that nobody answered expired"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "the held writes did not expire"),
        }
    }

    /// Keeps or drops one held entry, then lists the rest.
    #[cfg(feature = "held-memory")]
    pub(super) async fn held_request(&mut self, request: Request) -> Result<Response> {
        let Some(stores) = self.memory_stores()? else {
            return Ok(self.no_memory(off()));
        };
        let record = stores.record();
        let decided = match request {
            Request::MemoryKeep { id, digest } => {
                // The keep writes below the hold, so it is not held again.
                let store = crate::memory::written(&stores, &self.kit.config.memory.timezone);
                crate::held::keep(&record, store.as_ref(), id, &digest)
                    .await
                    .map(|_| ())
            }
            Request::MemoryDrop { id } => crate::held::drop_held(&record, id).map(|_| ()),
            _ => Ok(()),
        };
        match decided {
            Ok(()) => listing(&self.kit.config, Some(&record)),
            Err(message) => Ok(Response::Error { message }),
        }
    }

    /// The answer to a change of the memory while [`Self::memory_stores`]
    /// gives none: why the memory did not open, or `off` when the config
    /// turns it off (ADR `a-memory-that-does-not-open`).
    #[cfg(any(feature = "held-memory", feature = "entity-graph"))]
    #[cfg_attr(
        not(feature = "aletheia"),
        expect(
            clippy::unused_self,
            clippy::missing_const_for_fn,
            reason = "only the store of the aletheia build fails to open"
        )
    )]
    pub(super) fn no_memory(&self, off: String) -> Response {
        #[cfg(feature = "aletheia")]
        if self.kit.config.memory.enabled
            && let Some(why) = &self.kit.memory_down
        {
            return crate::memory_health::down_answer(why);
        }
        Response::Error { message: off }
    }

    /// The memory stores of the assistant, when the memory is on and open.
    /// A merge of entities uses them too.
    #[cfg(any(feature = "held-memory", feature = "entity-graph"))]
    pub(super) fn memory_stores(&mut self) -> Result<Option<crate::memory::Stores>> {
        if !self.kit.config.memory.enabled {
            return Ok(None);
        }
        #[cfg(feature = "aletheia")]
        if self.kit.memory_down.is_some() {
            return Ok(None);
        }
        let stores = self.kit.stores()?;
        #[cfg(feature = "aletheia")]
        if let Some(aletheia) = self.kit.aletheia.clone() {
            return Ok(Some(crate::memory::Stores::Aletheia(aletheia, stores)));
        }
        Ok(Some(crate::memory::Stores::Sqlite(stores)))
    }
}

/// A build without held memory refuses each decision.
#[cfg(not(feature = "held-memory"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with held memory can fail on the store"
)]
pub(super) fn refused(_request: &Request) -> Result<Response> {
    Ok(Response::Error { message: off() })
}
