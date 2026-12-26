//! A start whose workspace files are gone (ADR
//! `a-lost-workspace-starts-empty`).
//!
//! The state of the assistant names the newest snapshot of its workspace.
//! The state ships to the replica and the snapshots do not. So a home on a
//! new disk has a state that names a snapshot that is not there. Then each
//! file tool fails, a write too, and the op ends with no answer. The engine
//! never repairs that itself.

use anyhow::{Context as _, Result};
use autumn_harvest_agent::{AgentOp, Control, WorkspaceMount, WorkspaceRef, sqlite};

use super::Daemon;

/// The name of the folder that keeps the other snapshots of generation
/// `generation`, beside `workspace/`.
fn aside_name(generation: u64) -> String {
    format!("{}.before-{generation:016x}", crate::tools::WORKSPACE_DIR)
}

/// What the assistant reads about the loss of `head`.
#[cfg(feature = "followups")]
fn note(head: &WorkspaceRef) -> String {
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

impl Daemon {
    /// Clears the workspace when its files are gone, so the file tools work
    /// again, and books a wake that tells the owner. `head` is the snapshot
    /// that the state names.
    ///
    /// It runs once, before the first drive. A failure only logs: the
    /// messages that use no file still work, and the next start looks
    /// again.
    pub(super) async fn mend_workspace(&mut self, head: &WorkspaceRef) {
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
    /// best copy that is left, so a copy of each goes beside the workspace
    /// first. A copy that fails stops the reset.
    async fn clear_lost_workspace(&mut self, head: &WorkspaceRef) -> Result<bool> {
        let folder = crate::tools::workspace_for(&self.kit.db);
        let store =
            crate::workspace_blobs::reader(folder.clone(), self.kit.keys.workspace_codecs());
        let id = self.assistant().clone();
        let scope = WorkspaceMount::agent_scope(id.as_str());
        let found = crate::workspace_blobs::find(&store, &scope, head).await?;
        if !found.lost {
            return Ok(false);
        }
        if found.others {
            let aside = folder.with_file_name(aside_name(head.generation));
            crate::paths::private_folder(&aside)?;
            let copied = crate::workspace_blobs::copy_aside(&store, &scope, aside.clone())
                .await
                .context("keeping the older snapshots of the workspace")?;
            tracing::warn!(
                copied,
                folder = %aside.display(),
                "older snapshots of the workspace are kept here"
            );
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
        let key = format!("workspace-lost:{}", head.key());
        if let Err(error) = self.book_due_wake(stores, &key, &note(head)) {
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
