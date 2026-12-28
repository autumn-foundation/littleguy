//! The checkouts of the side threads (ADR `a-littleguy-has-side-threads`).
//!
//! The main chat and each side thread have a checkout of their own of a
//! project, so they write it at the same time. The checkout of a thread is
//! a linked worktree: a HEAD and an index of its own, on the objects and
//! the refs of the one git folder of the project. So a thread clones
//! nothing.
//!
//! `lg` writes the folder of a worktree itself and names it in `GIT_DIR`.
//! `git worktree add` would put a `.git` file in the checkout, where the
//! assistant can write.
//!
//! A project with a project Sprite has one work tree, on that Sprite. There
//! one conversation at a time writes it, and [`Holds`] keeps the turn.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use autumn_harvest_agent::AgentError;
use littleguy_core::subthread::{MAIN_SEAT, pushes};
use littleguy_core::{Project, ProjectsConfig, SubthreadId};
use tokio::sync::OwnedMutexGuard;

use super::git::Git;
use super::{Projects, refuse};
use crate::subthreads::holds::Holds;

/// The refs that name who pushed a topic last:
/// `refs/lg/pushed/<seat>/<topic>/+`. No topic holds a `+`, so the topics
/// `a` and `a/b` never meet here.
const PUSHED: &str = "refs/lg/pushed/";

/// The conversation that a set of project tools belongs to.
#[derive(Debug, Clone)]
pub(super) struct Conversation {
    /// Its seat. The main chat is [`MAIN_SEAT`].
    seat: u64,
    /// What the conversations of the assistant share.
    holds: Arc<Holds>,
}

/// The folders of the checkout of `project` for `seat` under `dir`: the
/// work tree and the git folder. No project name holds a `_`, so the
/// checkout of a thread never takes the name of a project.
fn place(dir: &Path, project: &str, seat: u64) -> (PathBuf, PathBuf) {
    let git = dir.join(".git").join(project);
    if seat == MAIN_SEAT {
        (dir.join(project), git)
    } else {
        (
            dir.join(format!("{project}_{seat}")),
            git.join("worktrees").join(seat.to_string()),
        )
    }
}

/// The name of `seat` for the model.
fn who(seat: u64) -> String {
    if seat == MAIN_SEAT {
        String::from("your main chat")
    } else {
        format!("your side thread #{seat}")
    }
}

/// The seats of the threads that have a checkout of `project` under `dir`.
fn linked(dir: &Path, project: &str) -> Vec<u64> {
    let (_, git) = place(dir, project, MAIN_SEAT);
    let mut seats: Vec<u64> = std::fs::read_dir(git.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    seats.sort_unstable();
    seats
}

/// An empty checkout whose first sync never reached a commit needs no remote.
fn empty_unsynced(work_tree: &Path, meta_dir: &Path) -> bool {
    std::fs::read_to_string(meta_dir.join("HEAD"))
        .is_ok_and(|head| head.trim_end() == "ref: refs/heads/none")
        && std::fs::read_dir(work_tree).is_ok_and(|mut entries| entries.next().is_none())
}

/// Whether a clean checkout's commits are reachable from a current remote
/// branch. Unknown history or an unavailable remote keeps the checkout.
async fn spent(git: &Git) -> bool {
    if !git.exists() {
        return empty_unsynced(&git.work_tree, &git.meta_dir);
    }
    if !git.work_tree.is_dir() {
        return false;
    }
    let status = ["status", "--porcelain=v1", "--untracked-files=all"];
    if !git.bytes(&status).await.is_ok_and(|bytes| bytes.is_empty()) {
        return false;
    }
    // A cached tracking ref can outlive its remote branch. Collect local
    // tips known to contain HEAD, then require a live branch at one of them.
    let Ok(tips) = git
        .bytes(&["for-each-ref", "--contains=HEAD", "--format=%(objectname)"])
        .await
    else {
        return false;
    };
    let Ok(tips) = std::str::from_utf8(&tips) else {
        return false;
    };
    let Ok(head) = git.bytes(&["rev-parse", "--verify", "HEAD"]).await else {
        return false;
    };
    let Ok(head) = std::str::from_utf8(&head) else {
        return false;
    };
    let known: HashSet<&str> = tips.lines().chain(head.lines()).collect();
    let Some(remote) = git.remote_heads().await else {
        return false;
    };
    remote
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .any(|(oid, name)| name.starts_with("refs/heads/") && known.contains(oid))
}

/// Removes the folder `path`, when it is there.
fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes the checkouts of the thread `id` under `dir` that hold nothing
/// to lose. The others stay, for a thread that comes back.
pub async fn tidy(
    dir: &Path,
    id: SubthreadId,
    holds: &Holds,
    remote: Option<(&ProjectsConfig, &str)>,
) {
    let Ok(projects) = std::fs::read_dir(dir.join(".git")) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(project) = project.file_name().into_string() else {
            continue;
        };
        if !linked(dir, &project).contains(&id.seat()) {
            continue;
        }
        let _refs = holds.refs(&project).await;
        let _writes = holds.checkout(&project, id.seat()).await;
        let (work_tree, meta_dir) = place(dir, &project, id.seat());
        let safe = if empty_unsynced(&work_tree, &meta_dir) {
            true
        } else if let Some((config, token)) = remote
            && let Some(configured) = config.project(&project)
        {
            let git = Git::new(
                work_tree.clone(),
                meta_dir.clone(),
                format!(
                    "{}/{}/{}.git",
                    config.git_url, configured.integration, configured.repo
                ),
                token.to_owned(),
                "littleguy",
            );
            spent(&git).await
        } else {
            false
        };
        if !safe {
            tracing::info!(%id, %project, "the checkout has work not verified on the remote, so it stays");
            continue;
        }
        if let Err(error) = remove(&work_tree).and_then(|()| remove(&meta_dir)) {
            tracing::warn!(%id, %project, %error, "the checkout of a side thread was not removed");
        }
    }
}

impl Projects {
    /// The tools for the conversation at `seat`, which shares `holds` with
    /// the others.
    #[must_use]
    pub fn with_seat(mut self, seat: u64, holds: Arc<Holds>) -> Self {
        self.conversation = Some(Conversation { seat, holds });
        self
    }

    /// The tools for the conversation at `seat`, with the holds of this
    /// one.
    #[cfg(all(feature = "project-sprite", feature = "jobs"))]
    pub(super) fn at_seat(&self, seat: u64) -> Self {
        let mut projects = self.clone();
        if let Some(conversation) = &mut projects.conversation {
            conversation.seat = seat;
        }
        projects
    }

    /// The seat of the conversation.
    pub(super) fn seat(&self) -> u64 {
        self.conversation.as_ref().map_or(MAIN_SEAT, |c| c.seat)
    }

    /// The seat of the checkout of `project`. The conversations share the
    /// one work tree of a project Sprite.
    fn checkout_seat(&self, project: &Project) -> u64 {
        if project.sprite {
            MAIN_SEAT
        } else {
            self.seat()
        }
    }

    /// The work tree and the git folder of `project` for this conversation.
    pub(super) fn place(&self, project: &Project) -> (PathBuf, PathBuf) {
        place(&self.dir.get(), &project.name, self.checkout_seat(project))
    }

    /// Takes the work tree of the project Sprite of `project` for this turn.
    ///
    /// # Errors
    ///
    /// Returns an error that names the conversation that writes it now.
    pub(super) fn hold(&self, project: &Project) -> Result<(), AgentError> {
        let Some(Conversation { seat, holds }) = &self.conversation else {
            return Ok(());
        };
        holds.take(&project.name, *seat).map_err(|holder| {
            refuse(format!(
                "{} works on the project Sprite of {} now, so nothing ran. It lets go when its \
                 turn and its jobs there end. Do other work, or tell the owner",
                who(holder),
                project.name
            ))
        })
    }

    /// Keeps the work tree of the project Sprite of `project` for a job of
    /// this conversation, until the answer drops.
    #[cfg(all(feature = "project-sprite", feature = "jobs"))]
    pub(super) fn hold_for_job(
        &self,
        project: &Project,
    ) -> Option<crate::subthreads::holds::JobHold> {
        self.conversation
            .as_ref()
            .map(|Conversation { seat, holds }| holds.job(&project.name, *seat))
    }

    /// Waits for the refs of `project`, which the conversations share. Two
    /// git calls that move one ref at the same time fail.
    pub(super) async fn refs(&self, project: &Project) -> Option<OwnedMutexGuard<()>> {
        match &self.conversation {
            Some(conversation) => Some(conversation.holds.refs(&project.name).await),
            None => None,
        }
    }

    /// Waits until no other call writes or removes the checkout that this
    /// conversation writes. A project Sprite has [`Self::hold`] for that.
    pub(super) async fn checkout(&self, project: &Project) -> Option<OwnedMutexGuard<()>> {
        let conversation = self.conversation.as_ref().filter(|_| !project.sprite)?;
        let Conversation { seat, holds } = conversation;
        Some(holds.checkout(&project.name, *seat).await)
    }

    /// Makes the worktree of this conversation, when it has none yet. The
    /// HEAD names a branch that never exists, so the checkout counts as
    /// empty until a sync moves it.
    pub(super) fn link(&self, project: &Project, git: &Git) -> std::io::Result<()> {
        if self.checkout_seat(project) == MAIN_SEAT || git.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&git.work_tree)?;
        std::fs::create_dir_all(&git.meta_dir)?;
        let write = |name: &str, text: &str| std::fs::write(git.meta_dir.join(name), text);
        write("commondir", "../..\n")?;
        write(
            "gitdir",
            &format!("{}\n", git.work_tree.join(".git").display()),
        )?;
        // git removes a worktree with no `.git` file after a while, unless
        // it is locked.
        write("locked", "lg keeps this checkout\n")?;
        write("HEAD", "ref: refs/heads/none\n")
    }

    /// The names of the threads that have a checkout of `project`, for the
    /// main chat.
    pub(super) fn threads_on(&self, project: &Project) -> Vec<String> {
        if self.seat() != MAIN_SEAT {
            return Vec::new();
        }
        linked(&self.dir.get(), &project.name)
            .into_iter()
            .map(|seat| format!("#{seat}"))
            .collect()
    }

    /// Removes the checkouts of the threads that hold nothing to lose,
    /// before the git folder of `project` goes. No thread writes its
    /// checkout until the answer drops, so keep it until that folder is
    /// gone. A write that comes after reads that the checkout is gone.
    ///
    /// # Errors
    ///
    /// Returns an error that names the threads with work that no branch of
    /// the remote holds. No checkout goes then.
    pub(super) async fn drop_threads(
        &self,
        project: &Project,
    ) -> Result<Vec<OwnedMutexGuard<()>>, AgentError> {
        let mut writes = Vec::new();
        if self.checkout_seat(project) != MAIN_SEAT {
            writes.extend(self.checkout(project).await);
            return Ok(writes);
        }
        let dir = self.dir.get();
        let mut busy = Vec::new();
        let mut done = Vec::new();
        for seat in linked(&dir, &project.name) {
            if let Some(Conversation { holds, .. }) = &self.conversation {
                writes.push(holds.checkout(&project.name, seat).await);
            }
            let (work_tree, meta_dir) = place(&dir, &project.name, seat);
            let git = self.git_at(project, work_tree, meta_dir);
            if spent(&git).await {
                done.push(git);
            } else {
                busy.push(format!("#{seat}"));
            }
        }
        if !busy.is_empty() {
            return Err(refuse(format!(
                "the checkout of {} stays: the side threads {} have work not verified on the remote. \
                 Each one pushes it with propose_branch, or drops it with project_drop",
                project.name,
                busy.join(", ")
            )));
        }
        for git in done {
            remove(&git.work_tree).map_err(|e| refuse(e.to_string()))?;
        }
        Ok(writes)
    }

    /// Checks that a push of `topic` to `branch` loses no commit of another
    /// conversation.
    ///
    /// # Errors
    ///
    /// Returns an error that names who pushed the topic last, when HEAD does
    /// not hold the commits of the branch.
    pub(super) async fn may_push(
        &self,
        git: &Git,
        topic: &str,
        branch: &str,
    ) -> Result<(), AgentError> {
        let recorded = self.pushed_by(git, topic).await?;
        // A branch with no record is older than the threads, or its host
        // lost the record. It counts as the main chat's.
        let last = recorded.first().copied().unwrap_or(MAIN_SEAT);
        if pushes(last, self.seat(), false) {
            return Ok(());
        }
        let name = format!("refs/heads/{branch}");
        let listed = git
            .ok(&["ls-remote", "--heads", &git.url, &name], true)
            .await
            .map_err(refuse)?;
        let Some((head, _)) = listed.split_once('\t') else {
            // Nobody has the branch now.
            return Ok(());
        };
        // A commit that is not here is not in HEAD either.
        let follows = git
            .run(&["merge-base", "--is-ancestor", head.trim(), "HEAD"], false)
            .await
            .is_ok_and(|output| output.ok);
        if pushes(last, self.seat(), follows) {
            return Ok(());
        }
        Err(refuse(format!(
            "{} pushed the topic `{topic}` last, and your checkout does not hold its commits. \
             Choose another topic. To go on from its commits, call project_sync with this topic \
             first",
            who(last)
        )))
    }

    /// The seats on record for `topic`.
    async fn pushed_by(&self, git: &Git, topic: &str) -> Result<Vec<u64>, AgentError> {
        let refs = git
            .ok(&["for-each-ref", "--format=%(refname)", PUSHED], false)
            .await
            .map_err(refuse)?;
        Ok(refs
            .lines()
            .filter_map(|name| name.strip_prefix(PUSHED)?.split_once('/'))
            .filter(|(_, rest)| rest.strip_suffix("/+") == Some(topic))
            .filter_map(|(seat, _)| seat.parse().ok())
            .collect())
    }

    /// Records that this conversation pushed `topic` last, at `head`. A
    /// failure only logs, because the push is done.
    pub(super) async fn note_push(&self, git: &Git, topic: &str, head: &str) {
        let name = |seat: u64| format!("{PUSHED}{seat}/{topic}/+");
        let noted = async {
            for seat in self.pushed_by(git, topic).await? {
                if seat != self.seat() {
                    git.ok(&["update-ref", "-d", &name(seat)], false)
                        .await
                        .map_err(refuse)?;
                }
            }
            git.ok(&["update-ref", &name(self.seat()), head], false)
                .await
                .map_err(refuse)
        };
        if let Err(error) = noted.await {
            tracing::warn!(%error, topic, "the record of who pushed a topic was not kept");
        }
    }
}

#[cfg(test)]
mod tests;
