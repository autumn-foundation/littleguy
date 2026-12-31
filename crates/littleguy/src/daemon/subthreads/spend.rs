//! What the side threads spent (ADR `a-side-thread-shows-its-cost`).
//!
//! Each thread has a cost ledger of its own, in its runtime file. So a read
//! of the spend opens the ledger of each thread that ran in the window.

use std::cmp::Reverse;
use std::sync::Arc;

use anyhow::Result;
use littleguy_stores::runlog::RunLog;
use littleguy_stores::runtime_reads::RuntimeReads;

use super::super::reads::{View, by_model, costly_first, ledger_row};
use super::{Threads, entry_of, refused};
use crate::protocol::{ModelSpend, Request, Response, ThreadSpend};

impl Threads {
    /// What the main chat and the threads spent since `since_ms`. A row of
    /// the threads says so after its model. `None` when no thread ran
    /// since.
    pub(super) async fn spend(&self, main: &View, since_ms: i64) -> Option<Response> {
        let (threads, missed) = match self.thread_spend(since_ms).await {
            Ok(spent) => spent,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the spend of the side threads was not read");
                (Vec::new(), true)
            }
        };
        if threads.is_empty() && !missed {
            return None;
        }
        match main.answer(&Request::Spend { since_ms }).await? {
            Ok(Response::Spend {
                since_ms,
                mut models,
                partial,
                ..
            }) => {
                models.extend(together(&threads));
                Some(Response::Spend {
                    since_ms,
                    models,
                    partial: partial || missed,
                    threads: if cfg!(feature = "thread-spend") {
                        threads
                    } else {
                        Vec::new()
                    },
                })
            }
            Ok(other) => Some(other),
            Err(error) => Some(refused(format!("{error:#}"))),
        }
    }

    /// What each thread spent since `since_ms`, the most expensive first,
    /// and whether the file of a thread did not come back to a new host.
    async fn thread_spend(&self, since_ms: i64) -> Result<(Vec<ThreadSpend>, bool)> {
        let seed = self.seed()?;
        let Some(stores) = seed.stores(false)? else {
            return Ok((Vec::new(), false));
        };
        let mut threads = stores.subthreads()?;
        threads.retain(|thread| thread.active_ms >= since_ms);
        let (mut files, mut missed) = (Vec::new(), false);
        for thread in &threads {
            match self.level(&seed, thread).await {
                // A thread with no message yet has no file.
                Ok(file) if file.exists() => files.push((entry_of(thread), file)),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(id = %thread.id, error = %format!("{error:#}"), "the spend of a side thread was not read");
                    missed = true;
                }
            }
        }
        let mut spent = tokio::task::spawn_blocking(move || {
            let mut spent = Vec::new();
            for (entry, file) in files {
                let rows = RunLog::over(Arc::new(RuntimeReads::new(&file))).usage(since_ms)?;
                if !rows.is_empty() {
                    spent.push(ThreadSpend {
                        thread: entry.id,
                        name: entry.name(),
                        models: costly_first(by_model(rows.iter().map(ledger_row))),
                    });
                }
            }
            Ok::<_, autumn_harvest_agent::AgentError>(spent)
        })
        .await??;
        spent.sort_by_key(|one| {
            let cost: u64 = one.models.iter().map(|row| row.cost_usd_micros).sum();
            (Reverse(cost), one.thread)
        });
        Ok((spent, missed))
    }

    /// What `thread` alone spent since `since_ms`, from its own ledger.
    #[cfg(feature = "thread-spend")]
    pub(super) async fn spend_of(
        &self,
        seed: &super::Seed,
        thread: &super::Subthread,
        since_ms: i64,
    ) -> Result<Response> {
        let file = self.level(seed, thread).await?;
        // A thread with no message yet has no file.
        let (models, partial) = if file.exists() {
            let runtime = Arc::new(RuntimeReads::new(&file));
            let keep_days = seed.view.config.runs.keep_days;
            super::super::reads::ledger_spend(&runtime, since_ms, keep_days).await?
        } else {
            (Vec::new(), false)
        };
        Ok(Response::Spend {
            since_ms,
            models,
            partial,
            threads: Vec::new(),
        })
    }
}

/// One row for each model that `threads` called, marked as theirs.
fn together(threads: &[ThreadSpend]) -> Vec<ModelSpend> {
    let rows = threads.iter().flat_map(|one| &one.models);
    costly_first(by_model(rows.map(|row| ModelSpend {
        model: format!("{} (threads)", row.model),
        ..row.clone()
    })))
}
