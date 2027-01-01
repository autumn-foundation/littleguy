//! What wakes a side thread besides a message (ADR
//! `a-thread-with-its-own-sprite`).
//!
//! The end of a job, and a failed check or a review of a pushed branch, belong to the
//! conversation that did the work. So the wake is a message that waits for a
//! turn of that thread, as one of the main chat does: a row first, then a
//! poke. A turn that runs takes it at its end, and a restart keeps it.
//!
//! `lg` writes the whole message. It holds no text of a tool, of zerg or of
//! GitHub, so it brings no mark of outside text. The tools that it names give
//! the details, and they mark what they read.

#[cfg(feature = "projects")]
use std::sync::Arc;

#[cfg(feature = "projects")]
use anyhow::{Context as _, Result};
use littleguy_core::SubthreadId;
use littleguy_stores::SqliteStores;

#[cfg(feature = "jobs")]
use super::HostLink;
#[cfg(feature = "projects")]
use super::Threads;
use super::now_ms;
#[cfg(feature = "projects")]
use crate::daemon::BranchNews;

/// The bell of the jobs of one side thread.
#[cfg(feature = "jobs")]
#[derive(Debug)]
pub(in crate::daemon) struct JobBell {
    /// The way to the host. A bell after a restart exists before it.
    host: HostLink,
    stores: SqliteStores,
    thread: SubthreadId,
}

#[cfg(feature = "jobs")]
impl JobBell {
    /// The bell of `thread`, whose daemon the threads of `host` run.
    pub(in crate::daemon) fn new(
        host: HostLink,
        stores: &SqliteStores,
        thread: SubthreadId,
    ) -> Self {
        Self {
            host,
            stores: stores.for_subthread(thread),
            thread,
        }
    }
}

#[cfg(feature = "jobs")]
impl crate::jobs::Waker for JobBell {
    fn thread(&self) -> Option<SubthreadId> {
        Some(self.thread)
    }

    fn book(&self, key: &str, job: &crate::jobs::JobId, _: &str) -> Option<i64> {
        let text = format!(
            "Background job {job} ended. Call job_status with this id to see how it went, then go \
             on with the work that it was for."
        );
        let booked = self
            .stores
            .wake_subthread(self.thread, key, &text, now_ms())
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "the end of a job woke no thread");
                None
            });
        // With no host yet, its start runs each message that waits.
        if booked.is_some()
            && let Some(host) = self.host.get()
        {
            host.poke(self.thread);
        }
        booked
    }

    #[cfg(feature = "project-sprite")]
    fn retry_booking(&self) -> bool {
        self.stores.subthread(self.thread).map_or(true, |thread| {
            thread.is_some_and(|row| row.phase != littleguy_core::subthread::Phase::Archived)
        })
    }

    fn cancel(&self, wake: i64) {
        if let Err(error) = self.stores.drop_ask(wake) {
            tracing::warn!(%error, wake, "the wake of a job did not cancel");
        }
    }
}

#[cfg(feature = "projects")]
impl Threads {
    /// Books `text` as a message for the next turn of `thread`, and opens its
    /// daemon. A second call with the same `key` books nothing. `None` when
    /// the thread takes no message.
    fn wake(
        self: &Arc<Self>,
        stores: &SqliteStores,
        thread: SubthreadId,
        key: &str,
        text: &str,
    ) -> Result<Option<i64>> {
        let booked = stores.wake_subthread(thread, key, text, now_ms())?;
        if booked.is_some() {
            self.poke(thread);
        }
        Ok(booked)
    }

    /// Wakes the thread that pushed the branch of `news` last. Returns
    /// whether one did: the wake is the main chat's otherwise.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(in crate::daemon) async fn wake_for_branch(
        self: &Arc<Self>,
        key: &str,
        news: &BranchNews,
    ) -> Result<bool> {
        let seed = self.seed()?;
        let Some(config) = seed.view.config.projects.as_ref() else {
            return Ok(false);
        };
        let agent = (seed.extras)()
            .keys
            .get(&config.git_token_env)
            .and_then(|token| crate::projects::agent_of_token(&token));
        let Some(agent) = agent else {
            return Ok(false);
        };
        let (repo, branch) = match news {
            BranchNews::Failed(check) => (&check.repo, &check.branch),
            BranchNews::Reviewed(review) => (&review.repo, &review.branch),
        };
        let dir = seed.folders.checkouts.get();
        let pushed =
            crate::projects::threads::pushed_last(&dir, config, &agent, repo, branch).await;
        let Some(pushed) = pushed else {
            return Ok(false);
        };
        let text = news_text(news, &pushed.topic, &pushed.project);
        let stores = seed.stores(true)?.context("the memory store is off")?;
        let booked = self.wake(&stores, pushed.thread, &format!("fleet:{key}"), &text)?;
        Ok(booked.is_some())
    }
}

/// The message that `news` of the branch of `topic` in `project` brings to
/// its thread.
#[cfg(feature = "projects")]
fn news_text(news: &BranchNews, topic: &str, project: &str) -> String {
    match news {
        BranchNews::Failed(_) => format!(
            "A check failed on your branch of the topic `{topic}` in the project `{project}`. Call \
             project_checks to see why. Fix it, and push the topic again. When the failure is not \
             yours to fix, say why."
        ),
        BranchNews::Reviewed(review) if !review.last => format!(
            "Your PR of the topic `{topic}` in the project `{project}` has a new review. Call \
             project_reviews to read it. Check each finding against the code. Fix what is right, \
             and push the topic again. Then answer each thread with answer_reviews: what you \
             changed, or why you changed nothing."
        ),
        BranchNews::Reviewed(_) => format!(
            "Your PR of the topic `{topic}` in the project `{project}` has one more review, and \
             the review bots had their rounds. Call project_reviews to read it. Push no more \
             fixes for it. File each finding that is right and still matters with the issues \
             tool, and answer each thread with answer_reviews: the issue, or why there is none. \
             Then tell the owner that the PR waits for them."
        ),
    }
}
