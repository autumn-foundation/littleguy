//! The conflict check beside the loop, and the owner's side of its ends
//! (ADR `a-fact-ends-what-it-makes-false`): list the ends of the last 30
//! days, and restore one.

use anyhow::Result;
use littleguy_core::Config;
use littleguy_stores::SqliteStores;

use super::Daemon;
use crate::protocol::Response;

/// The days of ends that the owner reads.
const ENDED_DAYS: i64 = 30;

/// How often the tick looks at the backlog.
#[cfg(feature = "fact-conflicts")]
const LOOK_EVERY: jiff::SignedDuration = jiff::SignedDuration::from_mins(1);

/// How long the backlog rests before a batch starts, so a pass writes all
/// its facts first.
#[cfg(feature = "fact-conflicts")]
const SETTLE_MS: i64 = 30_000;

/// Why the ends are off in this daemon.
fn off() -> String {
    if crate::features::has("fact-conflicts") {
        String::from("the memory is off: turn it on under [memory]")
    } else {
        crate::features::missing("the ends of facts", "fact-conflicts")
    }
}

/// The ends of the last 30 days, newest first, for the owner.
///
/// # Errors
///
/// Returns an error when the store fails.
#[cfg(feature = "fact-conflicts")]
pub(super) fn listing(config: &Config, stores: Option<&SqliteStores>) -> Result<Response> {
    let Some(stores) = stores.filter(|_| config.memory.enabled) else {
        return Ok(Response::Off { message: off() });
    };
    let since = jiff::Timestamp::now().as_millisecond() - ENDED_DAYS * 86_400_000;
    let ends = stores
        .ends_since(since)?
        .into_iter()
        .map(|end| crate::protocol::EndItem {
            id: end.id,
            block: end.block,
            entry: end.entry,
            ended_by: end.ended_by,
            at_ms: end.at_ms,
            restored: end.restored_ms.is_some(),
        })
        .collect();
    Ok(Response::MemoryEnded { ends })
}

/// A build without the check ends nothing.
#[cfg(not(feature = "fact-conflicts"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with the check reads the store"
)]
pub(super) fn listing(_config: &Config, _stores: Option<&SqliteStores>) -> Result<Response> {
    let _ = ENDED_DAYS;
    Ok(Response::Off { message: off() })
}

impl Daemon {
    /// Writes the ended entry `id` into its block again, with the date that
    /// it had, then lists the ends. A newer fact that the restore replaced is
    /// one of them.
    #[cfg(feature = "fact-conflicts")]
    pub(super) async fn restore_end(&mut self, id: i64) -> Result<Response> {
        let Some(stores) = self.memory_stores()? else {
            return Ok(Response::Error { message: off() });
        };
        let record = stores.record();
        let store = crate::memory::undated(&stores);
        if let Err(message) = crate::conflicts::restore(&record, store.as_ref(), id).await {
            return Ok(Response::Error { message });
        }
        listing(&self.kit.config, Some(&record))
    }

    /// Ends the entry `text` of `block` for the owner, then lists the ends.
    #[cfg(feature = "fact-conflicts")]
    pub(super) async fn end_entry(&mut self, block: &str, text: &str) -> Result<Response> {
        let Some(stores) = self.memory_stores()? else {
            return Ok(Response::Error { message: off() });
        };
        let record = stores.record();
        let store = crate::memory::undated(&stores);
        let scope = crate::memory::assistant_scope(self.kit.config.owner.as_str());
        if let Err(message) =
            crate::conflicts::end_for_owner(&record, store.as_ref(), &scope, block, text).await
        {
            return Ok(Response::Error { message });
        }
        listing(&self.kit.config, Some(&record))
    }

    /// Starts one batch of the conflict check beside the loop, when a pass
    /// put new facts in the backlog and no batch runs. The batch holds the
    /// Sprite while it runs (ADR `background-work-holds-the-sprite`).
    #[cfg(feature = "fact-conflicts")]
    pub(super) fn check_conflicts(&mut self, now: jiff::Timestamp) {
        if self
            .conflicts_seen
            .is_some_and(|at| now.duration_since(at) < LOOK_EVERY)
        {
            return;
        }
        self.conflicts_seen = Some(now);
        if self
            .conflict_check
            .as_ref()
            .is_some_and(|(task, _)| !task.is_finished())
        {
            return;
        }
        let started_for = self.conflict_check.as_ref().map(|(_, at)| *at);
        let checker = match self.checker() {
            Ok(Some(checker)) => checker,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the conflict check does not start");
                return;
            }
        };
        let newest = match checker.record.newest_check(checker.scope.as_str()) {
            Ok(Some(newest)) => newest,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "the backlog of the conflict check does not read");
                return;
            }
        };
        // One batch for each pass: a batch that failed leaves the rest for
        // the facts of the next pass.
        let fresh = started_for.is_none_or(|at| newest > at);
        if !fresh || now.as_millisecond() - newest < SETTLE_MS {
            return;
        }
        let task = crate::sprite_task::spawn(async move {
            match checker.run().await {
                Ok(report) => tracing::info!(
                    checked = report.checked,
                    calls = report.calls,
                    ended = report.ended.len(),
                    held = report.held,
                    failed = report.failed,
                    "a conflict check ran"
                ),
                Err(error) => tracing::warn!(%error, "the conflict check did not run"),
            }
        });
        self.conflict_check = Some((task, newest));
    }

    /// The checker of this daemon, when the memory is on.
    #[cfg(feature = "fact-conflicts")]
    fn checker(&mut self) -> Result<Option<crate::conflicts::Checker>> {
        let Some(stores) = self.memory_stores()? else {
            return Ok(None);
        };
        let config = &self.kit.config.memory;
        #[cfg(feature = "aletheia")]
        let ranker = match &stores {
            crate::memory::Stores::Aletheia(aletheia, _) => {
                crate::conflicts::Ranker::Meaning(std::sync::Arc::clone(aletheia))
            }
            crate::memory::Stores::Sqlite(_) => crate::conflicts::Ranker::Words,
        };
        #[cfg(not(feature = "aletheia"))]
        let ranker = crate::conflicts::Ranker::Words;
        Ok(Some(crate::conflicts::Checker {
            store: crate::memory::written(&stores, &config.timezone),
            record: stores.record(),
            ranker,
            model: std::sync::Arc::clone(&self.kit.model),
            scope: crate::memory::assistant_scope(self.kit.config.owner.as_str()),
            floor: f64::from(
                config
                    .conflict_floor
                    .unwrap_or(littleguy_core::conflict::DEFAULT_FLOOR_PERMILLE),
            ) / 1000.0,
            checks: config
                .conflict_checks
                .unwrap_or(littleguy_core::conflict::DEFAULT_CHECKS),
        }))
    }
}

/// A build without the check ends and restores nothing.
#[cfg(not(feature = "fact-conflicts"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with the check can fail on the store"
)]
pub(super) fn refused<T>(_asked: &T) -> Result<Response> {
    Ok(Response::Error { message: off() })
}
