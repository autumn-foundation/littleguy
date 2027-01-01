//! A start whose workspace files are gone (ADR
//! `a-lost-workspace-starts-empty`).
//!
//! The state of the assistant names the newest snapshot of its workspace.
//! The state ships to the replica and the snapshots do not. So a home on a
//! new disk has a state that names a snapshot that is not there. Then each
//! file tool fails, a write too, and the op ends with no answer. The engine
//! never repairs that itself.
//!
//! Before issue #678, the databases of one folder shared `workspace/`. So a
//! start also brings the files of its database to the folder of its own,
//! and spares the files of another one (ADR
//! `each-database-has-its-own-workspace`).

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context as _, Result};
use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::{
    AGENT_WORKFLOW_NAME, AgentError, AgentOp, Control, WorkspaceMount, WorkspaceRef,
    WorkspaceStore, sqlite,
};

#[cfg(feature = "followups")]
use littleguy_core::SubthreadId;

use super::Daemon;
use crate::workspace_blobs::Known;

/// What the main chat reads about the loss of `head`, the workspace of the
/// side thread `thread` or its own.
#[cfg(feature = "followups")]
fn note(head: &WorkspaceRef, thread: Option<SubthreadId>) -> String {
    if let Some(thread) = thread {
        return format!(
            "The workspace files of your side thread {thread} were gone from the disk: {} in \
             all, {} bytes. That thread now has an empty workspace. Your own files are not \
             part of this loss. Tell the owner.",
            head.files, head.bytes,
        );
    }
    format!(
        "The files of your workspace were gone from the disk when lg started: {}, {} bytes. \
         Your workspace is now empty, and the file tools work again. Tell the owner now that \
         the files are lost, and name the ones that you remember. Do not write them again from \
         memory unless the owner asks.",
        if head.files == 1 {
            String::from("1 file")
        } else {
            format!("{} files", head.files)
        },
        head.bytes,
    )
}

/// Copies each snapshot of `scope` in `store` to the folder of `generation`
/// beside `folder`, the workspace.
async fn keep_aside(
    store: &WorkspaceStore,
    scope: &str,
    folder: &Path,
    generation: u64,
    codecs: PayloadCodecs,
) -> Result<()> {
    let aside = crate::tools::workspace_aside(folder, generation);
    crate::paths::private_folder(&aside)?;
    let copied = crate::workspace_blobs::copy_aside(store, scope, aside.clone(), codecs)
        .await
        .context("keeping the other snapshots of the workspace")?;
    if copied > 0 {
        tracing::warn!(
            copied,
            folder = %aside.display(),
            "other snapshots of the workspace are kept here"
        );
    }
    Ok(())
}

/// Brings the files of the database `db` to the folder of its own. `ours`
/// says which digests the run of the assistant recorded.
async fn bring_workspace(
    db: &Path,
    scope: &str,
    known: Known<'_>,
    ours: &(impl Fn(&BTreeSet<String>) -> Result<BTreeSet<String>, AgentError> + Sync),
) -> Result<()> {
    let folder = crate::tools::workspace_for(db);
    let mut others =
        crate::tools::workspaces_beside(db).context("looking for the workspace folders")?;
    others.retain(|other| other.file_name() != folder.file_name());
    let copied = crate::workspace_blobs::bring(&folder, &others, scope, known, ours).await?;
    if copied > 0 {
        tracing::info!(
            copied,
            folder = %folder.display(),
            "the workspace files of this database are now in the folder of its own"
        );
    }
    Ok(())
}

/// Copies the files of another database in the folder of `db` aside. The
/// next write deletes older snapshots, even when we have a head. One
/// that its run did not record can be the only copy of those files.
async fn spare_others(
    db: &Path,
    scope: &str,
    head: Option<&WorkspaceRef>,
    codecs: PayloadCodecs,
    ours: &(impl Fn(&BTreeSet<String>) -> Result<BTreeSet<String>, AgentError> + Sync),
) -> Result<()> {
    let folder = crate::tools::workspace_for(db);
    if let Some(newest) = crate::workspace_blobs::foreign(&folder, scope, head, ours).await? {
        let store = crate::workspace_blobs::reader(folder.clone(), codecs.clone());
        // A lost head triggers another copy before reset. Use the same
        // folder so that copy skips the snapshots already kept here.
        let generation = head.map_or(newest, |h| h.generation);
        keep_aside(&store, scope, &folder, generation, codecs).await?;
    }
    Ok(())
}

impl Daemon {
    /// Puts the files of this database in the folder of its own, before the
    /// first drive. `known` is what the state says about them.
    ///
    /// Returns whether the look ended. A failed look only logs, as in
    /// [`Self::mend_workspace`], but it proves no loss: the files can still
    /// be in the folder that did not read. So the caller then clears
    /// nothing, and the next start looks again.
    ///
    /// While the files of another database have no copy, each write of a
    /// workspace file fails, because it would delete them. The rest works.
    ///
    /// The future holds no borrow of the daemon, which no other thread may
    /// share.
    pub(super) fn settle_workspace<'a>(
        &self,
        known: Known<'a>,
    ) -> impl Future<Output = bool> + Send + use<'a> {
        // A side thread is alone in its folder.
        #[cfg(feature = "subthreads")]
        let alone = self.kit.seat.is_some();
        #[cfg(not(feature = "subthreads"))]
        let alone = false;
        let db = self.kit.db.clone();
        let scope = WorkspaceMount::agent_scope(self.assistant().as_str());
        let codecs = self.kit.keys.workspace_codecs();
        let ours = self.recorded();
        let hold = std::sync::Arc::clone(&self.kit.workspace_hold);
        async move {
            if alone {
                return true;
            }
            let spared = spare_others(&db, &scope, known.head, codecs, &ours).await;
            hold.set(spared.is_err());
            if let Err(error) = spared {
                tracing::error!(
                    error = %format!("{error:#}"),
                    "the workspace files of another database have no copy, so the \
                     workspace takes no write"
                );
            }
            let looked = bring_workspace(&db, &scope, known, &ours).await;
            if let Err(error) = &looked {
                tracing::error!(
                    error = %format!("{error:#}"),
                    "the look for the workspace files of this database failed"
                );
            }
            looked.is_ok()
        }
    }

    /// Finds which digests the run of the assistant recorded. The run
    /// records each snapshot that a file tool saved.
    fn recorded(
        &self,
    ) -> impl Fn(&BTreeSet<String>) -> Result<BTreeSet<String>, AgentError> + Send + Sync + use<>
    {
        let runtime = self.kit.runtime.clone();
        let id = self.assistant().clone();
        move |digests| {
            if digests.is_empty() {
                return Ok(BTreeSet::new());
            }
            littleguy_stores::runtime_state::recorded(
                &runtime,
                AGENT_WORKFLOW_NAME,
                id.as_str(),
                digests,
            )
        }
    }

    /// Look for the committed files before declaring them lost. At startup
    /// the first write may still be inside an op waiting for approval. In
    /// that case check once more when the last wait ends (#712).
    pub(super) async fn check_workspace(
        &mut self,
        state: Option<&autumn_harvest_agent::AgentState>,
    ) {
        let head = state.and_then(|state| state.workspace.as_ref());
        let generation = state.map_or(0, |state| state.workspace_generation);
        let looked = self.settle_workspace(Known { head, generation }).await;
        self.workspace_check =
            if looked && head.is_none() && self.waiting.is_some() && self.kit.config.tools.files {
                super::WorkspaceCheck::AfterApproval
            } else {
                super::WorkspaceCheck::Complete
            };
        if let Some(head) = head.filter(|_| looked) {
            self.mend_workspace(head).await;
        }
    }

    /// Clears the workspace when its files are gone, so the file tools work
    /// again, and books a wake that tells the owner. `head` is the snapshot
    /// that the state names.
    ///
    /// A failure only logs: the messages that use no file still work, and
    /// the next start looks again.
    async fn mend_workspace(&mut self, head: &WorkspaceRef) {
        if !self.kit.config.tools.files {
            return;
        }
        match self.clear_lost_workspace(head).await {
            Ok(false) => {}
            Ok(true) => {
                tracing::warn!(
                    files = head.files,
                    bytes = head.bytes,
                    "the workspace files are gone from the disk, so the workspace starts empty"
                );
                self.tell_of_loss(head);
            }
            Err(error) => tracing::error!(
                error = %format!("{error:#}"),
                "the check of the workspace files failed"
            ),
        }
    }

    /// Sends the reset of the workspace when `head` is lost. Returns
    /// whether it was.
    ///
    /// The reset deletes each older snapshot. The disk can hold one, such
    /// as after a restore of an old checkpoint of the disk. It is then the
    /// best copy that is left. It can also be of another database. So a
    /// copy of each goes beside the workspace first. A copy that fails stops
    /// the reset.
    async fn clear_lost_workspace(&mut self, head: &WorkspaceRef) -> Result<bool> {
        let folder = crate::tools::workspace_for(&self.kit.db);
        let store =
            crate::workspace_blobs::reader(folder.clone(), self.kit.keys.workspace_codecs());
        let id = self.assistant().clone();
        let scope = WorkspaceMount::agent_scope(id.as_str());
        let found = crate::workspace_blobs::find(&store, &scope, head, &self.recorded()).await?;
        if !found.lost {
            return Ok(false);
        }
        if found.others {
            keep_aside(
                &store,
                &scope,
                &folder,
                head.generation,
                self.kit.keys.workspace_codecs(),
            )
            .await?;
        }
        // One loss of one head clears once, also when a start dies here.
        let key = format!("workspace-lost:{}", head.key());
        let op = AgentOp::Control(Control::ResetWorkspace);
        sqlite::send(&mut self.rt, &id, &op, Some(&key))?;
        Ok(true)
    }

    /// Books a wake that is due now, whose note tells the assistant about
    /// the loss of `head`. The key keeps a second start from a second wake.
    #[cfg(feature = "followups")]
    fn tell_of_loss(&self, head: &WorkspaceRef) {
        let Some(stores) = self
            .kit
            .stores
            .as_ref()
            .filter(|_| self.kit.config.tools.plans)
        else {
            return;
        };
        #[cfg(feature = "subthreads")]
        let thread = self.kit.seat.as_ref().map(|seat| seat.id);
        #[cfg(not(feature = "subthreads"))]
        let thread = None;
        // Two threads can lose the same copy.
        let whose = thread.map_or_else(String::new, |thread| format!(":{thread}"));
        let key = format!("workspace-lost:{}{whose}", head.key());
        if let Err(error) = self.book_due_wake(stores, &key, &note(head, thread)) {
            tracing::warn!(error = %format!("{error:#}"), "no wake tells of the lost files");
        }
    }

    /// A build without follow-ups keeps no wakes, so only the log tells.
    #[cfg(not(feature = "followups"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with follow-ups reads the daemon"
    )]
    const fn tell_of_loss(&self, _: &WorkspaceRef) {}
}

#[cfg(all(test, feature = "followups"))]
mod tests {
    use super::*;

    #[test]
    fn the_note_names_the_thread_that_lost_its_files() {
        let head = WorkspaceRef {
            digest: String::from("d"),
            bytes: 3,
            files: 1,
            generation: 1,
        };
        assert!(note(&head, None).starts_with("The files of your workspace"));
        let thread = SubthreadId::new(3).unwrap();
        assert!(note(&head, Some(thread)).contains("side thread #3"));
    }
}
