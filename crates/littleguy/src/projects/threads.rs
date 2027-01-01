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
//! one conversation at a time writes it, and [`Holds`] keeps the turn. A
//! thread that zerg gave a project Sprite of its own writes only that one, so
//! it waits for nobody (ADR `a-thread-with-its-own-sprite`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use autumn_harvest_agent::AgentError;
use littleguy_core::subthread::{MAIN_SEAT, pushes, tree_seat};
use littleguy_core::{Project, ProjectsConfig, SubthreadId};
use tokio::sync::OwnedMutexGuard;

use super::git::Git;
use super::login::Logins;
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
    /// The project where it has a project Sprite of its own.
    own: Option<String>,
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

/// The empty folder where git runs for the project Sprite of `seat` alone.
/// Its name says that the thread has one.
fn sprite_place(dir: &Path, project: &str, seat: u64) -> PathBuf {
    dir.join(".sprite").join(format!("{project}_{seat}"))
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

/// Removes the marks of the project Sprite of the thread at `seat`, which
/// went. A mark that stays only keeps a commit, so a failure logs.
#[cfg(feature = "project-sprite")]
async fn forget_marks(git: &Git, seat: u64) {
    let git = git.clone().of_seat(seat);
    let forgot = async {
        let listed = git
            .bytes(&["for-each-ref", "--format=delete %(refname)", &git.mark("")])
            .await?;
        git.bytes_in(&["update-ref", "--stdin"], &listed).await
    };
    if let Err(error) = forgot.await {
        tracing::warn!(%error, seat, "the marks of a side thread stay in the git folder");
    }
}

/// Whether the project Sprite of the thread at `seat` holds nothing to lose.
/// `git` is the git of that thread, and `working` says that a job of it runs.
#[cfg(feature = "project-sprite")]
async fn sprite_spent(
    config: &ProjectsConfig,
    token: &str,
    project: &str,
    seat: u64,
    git: &Git,
    working: bool,
) -> bool {
    match super::zerg::Zerg::new(&config.git_url, token.to_owned()) {
        Ok(zerg) => {
            let git = git.clone().of_seat(seat);
            super::sprite::spent(&zerg.on_own(project, seat), project, &git, working).await
        }
        Err(error) => {
            tracing::warn!(%error, "the client of zerg did not start");
            false
        }
    }
}

/// A build without project Sprites cannot ask zerg, so the checkout stays.
#[cfg(not(feature = "project-sprite"))]
#[expect(
    clippy::unused_async,
    reason = "the build with project Sprites asks zerg"
)]
async fn sprite_spent(_: &ProjectsConfig, _: &str, _: &str, _: u64, _: &Git, _: bool) -> bool {
    false
}

/// Removes the checkouts of the thread `id` under `dir` that hold nothing
/// to lose. The others stay, for a thread that comes back.
pub async fn tidy(
    dir: &Path,
    id: SubthreadId,
    holds: &Holds,
    remote: Option<(&ProjectsConfig, &Logins)>,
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
        let working = holds.runs_own_job(&project, id.seat());
        let (mut work_tree, meta_dir) = place(dir, &project, id.seat());
        let own = sprite_place(dir, &project, id.seat());
        let on_sprite = own.is_dir();
        if on_sprite {
            work_tree = own;
        }
        let safe = if !working && empty_unsynced(&work_tree, &meta_dir) {
            true
        } else if let Some((config, logins)) = remote
            && let Some(configured) = config.project(&project)
        {
            let git = Git::new(
                work_tree.clone(),
                meta_dir.clone(),
                config.remote_url(configured),
                logins.login(configured),
                "littleguy",
            );
            if on_sprite {
                sprite_spent(
                    config,
                    logins.proxy_token(),
                    &project,
                    id.seat(),
                    &git,
                    working,
                )
                .await
            } else {
                spent(&git).await
            }
        } else {
            false
        };
        if !safe {
            tracing::info!(%id, %project, "the checkout has work not verified on the remote, so it stays");
            continue;
        }
        #[cfg(feature = "project-sprite")]
        if on_sprite {
            let (tree, git) = (dir.to_path_buf(), dir.join(".git").join(&project));
            let git = Git::new(tree, git, String::new(), String::new(), "littleguy");
            forget_marks(&git, id.seat()).await;
        }
        if let Err(error) = remove(&work_tree).and_then(|()| remove(&meta_dir)) {
            tracing::warn!(%id, %project, %error, "the checkout of a side thread was not removed");
        }
    }
}

/// The seats on record for `topic` in `git`.
async fn pushed_by(git: &Git, topic: &str) -> Result<Vec<u64>, String> {
    let refs = git
        .ok(&["for-each-ref", "--format=%(refname)", PUSHED], false)
        .await?;
    Ok(refs
        .lines()
        .filter_map(|name| name.strip_prefix(PUSHED)?.split_once('/'))
        .filter(|(_, rest)| rest.strip_suffix("/+") == Some(topic))
        .filter_map(|(seat, _)| seat.parse().ok())
        .collect())
}

/// A branch of the assistant that a side thread pushed last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pushed {
    /// The thread.
    pub thread: SubthreadId,
    /// The project.
    pub project: String,
    /// The topic of the branch.
    pub topic: String,
}

/// The side thread that pushed `branch` of the repository `repo` last. The
/// git folders under `dir` hold the record. `None` when the main chat did, or
/// nobody here.
///
/// The record keeps the topic only. So a branch in the namespace of another
/// agent than `agent` has no thread here.
pub async fn pushed_last(
    dir: &Path,
    config: &ProjectsConfig,
    agent: &str,
    repo: &str,
    branch: &str,
) -> Option<Pushed> {
    let (owner, topic) = branch.strip_prefix("lg/")?.split_once('/')?;
    if owner != agent {
        return None;
    }
    for project in config.projects.iter().filter(|p| p.repo == repo) {
        let (work_tree, meta_dir) = place(dir, &project.name, MAIN_SEAT);
        if !meta_dir.is_dir() {
            continue;
        }
        // The checkout can be on a project Sprite, and git runs in a folder.
        let work_tree = if work_tree.is_dir() {
            work_tree
        } else {
            dir.to_path_buf()
        };
        let git = Git::new(
            work_tree,
            meta_dir,
            String::new(),
            String::new(),
            "littleguy",
        );
        let seat = match pushed_by(&git, topic).await {
            Ok(seats) => seats.first().copied(),
            Err(error) => {
                tracing::warn!(%error, project = %project.name, "the pushes were not read");
                None
            }
        };
        if let Some(thread) = seat
            .and_then(|seat| u32::try_from(seat).ok())
            .and_then(|seat| SubthreadId::new(seat).ok())
        {
            return Some(Pushed {
                thread,
                project: project.name.clone(),
                topic: topic.to_owned(),
            });
        }
    }
    None
}

impl Projects {
    /// The tools for the conversation at `seat`, which shares `holds` with
    /// the others.
    #[must_use]
    pub fn with_seat(mut self, seat: u64, holds: Arc<Holds>) -> Self {
        self.conversation = Some(Conversation {
            seat,
            holds,
            own: None,
        });
        self
    }

    /// The tools of a side thread that has a project Sprite of its own for
    /// the project `own`. [`Self::with_seat`] comes first: the main chat has
    /// none.
    #[must_use]
    pub fn with_own_sprite(mut self, own: Option<String>) -> Self {
        let Some(conversation) = self.conversation.as_mut().filter(|c| c.seat != MAIN_SEAT) else {
            return self;
        };
        #[cfg(feature = "project-sprite")]
        if let (Some(zerg), Some(own)) = (&self.zerg, &own) {
            self.zerg = Some(Arc::new(zerg.on_own(own, conversation.seat)));
        }
        conversation.own = own;
        self
    }

    /// Whether this conversation has a project Sprite of its own for
    /// `project`.
    pub(super) fn owns(&self, project: &Project) -> bool {
        let own = self.conversation.as_ref().and_then(|c| c.own.as_deref());
        project.sprite && own == Some(project.name.as_str())
    }

    /// The tools for the conversation at `seat`, with the holds of this
    /// one. `own` is the project where it has a project Sprite of its own.
    #[cfg(all(feature = "project-sprite", feature = "jobs"))]
    pub(super) fn at_seat(&self, seat: u64, own: Option<String>) -> Self {
        let mut projects = self.clone();
        if let Some(conversation) = &mut projects.conversation {
            conversation.seat = seat;
        }
        projects.with_own_sprite(own)
    }

    /// The seat of the conversation.
    pub(super) fn seat(&self) -> u64 {
        self.conversation.as_ref().map_or(MAIN_SEAT, |c| c.seat)
    }

    /// The seat of the checkout of `project`. The conversations share the
    /// one work tree of a project Sprite, unless this one has its own.
    fn checkout_seat(&self, project: &Project) -> u64 {
        tree_seat(self.seat(), project.sprite, self.owns(project))
    }

    /// The work tree and the git folder of `project` for this conversation.
    pub(super) fn place(&self, project: &Project) -> (PathBuf, PathBuf) {
        let (dir, seat) = (self.dir.get(), self.checkout_seat(project));
        let (work_tree, meta_dir) = place(&dir, &project.name, seat);
        if self.owns(project) {
            (sprite_place(&dir, &project.name, seat), meta_dir)
        } else {
            (work_tree, meta_dir)
        }
    }

    /// Takes the work tree of the project Sprite of `project` for this turn.
    ///
    /// # Errors
    ///
    /// Returns an error that names the conversation that writes it now.
    pub(super) fn hold(&self, project: &Project) -> Result<(), AgentError> {
        let Some(Conversation { seat, holds, .. }) = &self.conversation else {
            return Ok(());
        };
        // Nobody else writes the Sprite of this thread.
        if self.owns(project) {
            return Ok(());
        }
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
    /// this conversation, until the answer drops. On a Sprite of its own,
    /// the job keeps nobody out, and only its checkout stays.
    #[cfg(feature = "project-sprite")]
    pub(super) fn hold_for_job(
        &self,
        project: &Project,
    ) -> Option<crate::subthreads::holds::JobHold> {
        self.conversation
            .as_ref()
            .map(|Conversation { seat, holds, .. }| {
                if self.owns(project) {
                    holds.own_job(&project.name, *seat)
                } else {
                    holds.job(&project.name, *seat)
                }
            })
    }

    /// [`Self::hold_for_job`] for a command or a job that starts now. A
    /// cleanup of the checkout ends first, or it sees the hold.
    #[cfg(feature = "project-sprite")]
    pub(super) async fn pin(&self, project: &Project) -> Option<crate::subthreads::holds::JobHold> {
        let _writes = self.checkout(project).await;
        self.hold_for_job(project)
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
        let conversation = self
            .conversation
            .as_ref()
            .filter(|_| !project.sprite || self.owns(project))?;
        let Conversation { seat, holds, .. } = conversation;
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
        let mut working = Vec::new();
        let mut done = Vec::new();
        for seat in linked(&dir, &project.name) {
            if let Some(Conversation { holds, .. }) = &self.conversation {
                writes.push(holds.checkout(&project.name, seat).await);
            }
            let works = self
                .conversation
                .as_ref()
                .is_some_and(|own| own.holds.runs_own_job(&project.name, seat));
            let (mut work_tree, meta_dir) = place(&dir, &project.name, seat);
            let own = sprite_place(&dir, &project.name, seat);
            let on_sprite = own.is_dir();
            if on_sprite {
                work_tree = own;
            }
            let git = self.git_at(project, work_tree, meta_dir);
            let spent = if on_sprite {
                sprite_spent(
                    &self.config,
                    self.logins.proxy_token(),
                    &project.name,
                    seat,
                    &git,
                    works,
                )
                .await
            } else {
                spent(&git).await
            };
            if spent {
                done.push((seat, git));
            } else if works {
                working.push(format!("#{seat}"));
            } else {
                busy.push(format!("#{seat}"));
            }
        }
        if !working.is_empty() {
            return Err(refuse(format!(
                "the checkout of {} stays: a command or a job of the side threads {} still runs on their own \
                 project Sprites. Try again when it ends",
                project.name,
                working.join(", ")
            )));
        }
        if !busy.is_empty() {
            return Err(refuse(format!(
                "the checkout of {} stays: the side threads {} have work not verified on the remote. \
                 Each one pushes it with propose_branch, or drops it with project_drop",
                project.name,
                busy.join(", ")
            )));
        }
        for (seat, git) in done {
            #[cfg(feature = "project-sprite")]
            forget_marks(&git, seat).await;
            #[cfg(not(feature = "project-sprite"))]
            let _ = seat;
            // A folder can lose files before its removal fails.
            remove(&git.work_tree).map_err(|e| littleguy_core::refusal::unsure(e.to_string()))?;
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
        pushed_by(git, topic).await.map_err(refuse)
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
