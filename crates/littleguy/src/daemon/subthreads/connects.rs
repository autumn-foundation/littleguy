//! A call of a side thread that waits for an account goes on once the
//! owner connects it (ADR `a-side-thread-goes-on-after-a-connect`).
//!
//! The main chat looks at its own wait at each tick. A thread that waits
//! has no loop, so the host knows which account each one waits for, and
//! looks for it beside the loop of the main chat. It opens a thread only
//! when its account is there.

use std::collections::BTreeSet;
use std::sync::{Arc, PoisonError};

use littleguy_core::SubthreadId;
use littleguy_core::subthread::{Event, goes_on};
use littleguy_stores::SqliteStores;

use super::super::Daemon;
use super::{LATER_MS, Threads, now_ms};
use crate::approvals;
use crate::oauth::Lister;

/// The account that a thread waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Wanted {
    /// The integration key of the account.
    account: String,
    /// When the next look is due. It is later after an open that failed.
    from_ms: i64,
}

impl Threads {
    /// Keeps the account that the thread `id` waits for, or forgets it.
    pub(super) fn mind_connect(&self, daemon: &Daemon, id: SubthreadId) {
        let account = daemon
            .waiting_connect()
            .and_then(|record| approvals::connect_integration(&record).map(str::to_owned));
        let mut connects = self.connects.lock().unwrap_or_else(PoisonError::into_inner);
        match account {
            Some(account) => connects.insert(
                id,
                Wanted {
                    account,
                    from_ms: 0,
                },
            ),
            None => connects.remove(&id),
        };
    }

    /// Looks for the accounts that the threads wait for at each tick, until
    /// the host stops. With no such thread, a look reads nothing.
    pub(super) async fn watch_connects(self: Arc<Self>) {
        let mut ticker = tokio::time::interval(super::super::TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if *self.closing.borrow() {
                return;
            }
            self.look_for_accounts().await;
        }
    }

    /// Goes on with each thread whose account is there now.
    async fn look_for_accounts(self: &Arc<Self>) {
        let now_ms = now_ms();
        let accounts: BTreeSet<String> = {
            let connects = self.connects.lock().unwrap_or_else(PoisonError::into_inner);
            connects
                .values()
                .filter(|wanted| wanted.from_ms <= now_ms)
                .map(|wanted| wanted.account.clone())
                .collect()
        };
        if accounts.is_empty() {
            return;
        }
        let Some(lister) = self.lister() else {
            return;
        };
        for account in accounts {
            if !has(&lister, &account).await {
                continue;
            }
            // The next settle of a thread puts it back while it still waits.
            let ready: Vec<SubthreadId> = {
                let mut connects = self.connects.lock().unwrap_or_else(PoisonError::into_inner);
                let due = |wanted: &Wanted| wanted.account == account && wanted.from_ms <= now_ms;
                let ready = connects
                    .iter()
                    .filter(|(_, wanted)| due(wanted))
                    .map(|(id, _)| *id)
                    .collect();
                connects.retain(|_, wanted| !due(wanted));
                ready
            };
            for id in ready {
                self.open_for(id, account.clone());
            }
        }
    }

    /// Opens the thread `id` beside the caller, so its loop finds `account`.
    /// A thread that does not open keeps its wait, and the host tries again
    /// in a minute.
    fn open_for(self: &Arc<Self>, id: SubthreadId, account: String) {
        let threads = Arc::clone(self);
        crate::sprite_task::spawn(async move {
            match threads.enter_parts(id).await {
                // The nudge comes while the handle lives, so the loop sees it.
                Ok((_handle, parts)) => parts.nudge.notify_one(),
                Err(error) => {
                    tracing::warn!(%id, account, error = %format!("{error:#}"), "a side thread did not go on after a connect");
                    let mut connects = threads
                        .connects
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    connects.entry(id).or_insert_with(|| Wanted {
                        account,
                        from_ms: now_ms().saturating_add(LATER_MS),
                    });
                }
            }
        });
    }

    /// The accounts of the owner, when this daemon keeps some.
    fn lister(&self) -> Option<Lister> {
        self.seed().ok()?.view.connections.clone()
    }

    /// Answers `Connected` to the connect request that the thread `id`
    /// waits on, once the owner has the account, and drives the turn. The
    /// caller settles the thread. The answer goes to the approver, unless
    /// the turn owes the main chat a report.
    pub(super) async fn go_on(&self, daemon: &mut Daemon, stores: &SqliteStores, id: SubthreadId) {
        let Some(record) = daemon.waiting_connect() else {
            return;
        };
        let (Some(account), Some(lister)) =
            (approvals::connect_integration(&record), self.lister())
        else {
            return;
        };
        let connected = has(&lister, account).await;
        let turn = match stores.turn_of(id) {
            Ok(Some(turn)) => turn,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%id, %error, "the turn of a side thread was not read");
                return;
            }
        };
        if !goes_on(true, connected, turn.stopping) {
            return;
        }
        if let Err(error) = stores.move_subthread(id, Event::Start, now_ms()) {
            tracing::warn!(%id, %error, "the phase of a side thread did not change");
        }
        if let Some(text) = daemon.go_on_connected(&record).await
            && !turn.owes
        {
            #[cfg(feature = "thread-notices")]
            let text = daemon.signed(text);
            daemon.tell_connected(&record, &text).await;
        }
    }
}

/// Whether the owner has a working connection of `account`. A store that
/// does not read, or a remote that does not answer, counts as no: the next
/// look asks again.
async fn has(lister: &Lister, account: &str) -> bool {
    lister.has(account).await.unwrap_or_else(|error| {
        tracing::warn!(account, error = %format!("{error:#}"), "the connections did not read");
        false
    })
}
