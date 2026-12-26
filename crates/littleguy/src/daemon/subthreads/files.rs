//! The files of a side thread go back to the main chat (ADR
//! `a-littleguy-has-side-threads`).
//!
//! A thread starts with a copy of the files. That copy is the base of a
//! three-way merge: the changes of the thread and of the main chat since
//! then both stay. The engine deletes the old snapshots of a workspace, so
//! the base is a copy of its own, in `base/` beside the runtime file.
//!
//! After a merge, the files of the thread are the new base. A tool call can
//! run again after a crash. So the base before the merge stays, with the
//! key of the call, and the second run starts from it again.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use autumn_harvest_agent::swarm::{Files, MergeResult, three_way};
use autumn_harvest_agent::{Workspace, WorkspaceMount, WorkspaceRef, WorkspaceStore};
use littleguy_core::SubthreadId;
use littleguy_stores::SqliteStores;
use littleguy_stores::subthreads::Subthread;
use serde::{Deserialize, Serialize};

use super::{Seed, Threads};

/// The folder of the bases, beside the runtime file of the thread.
const BASE_DIR: &str = "base";

/// The scope of the bases in their folder.
const SCOPE: &str = "base";

/// Which files the next merge of a thread starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Base {
    now: WorkspaceRef,
    /// The call of the last merge, and the base that it started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merged: Option<(String, Option<WorkspaceRef>)>,
}

impl Base {
    /// The base of the call `key`.
    fn of_call(&self, key: &str) -> Option<&WorkspaceRef> {
        match &self.merged {
            Some((merged, before)) if merged == key => before.as_ref(),
            _ => Some(&self.now),
        }
    }
}

/// The base of the thread in `stores`. A text that no version wrote reads as
/// none, so the merge asks about each file that differs.
fn base_in(stores: &SqliteStores, id: SubthreadId) -> Result<Option<Base>> {
    Ok(stores
        .merge_base(id)?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

impl Seed {
    /// The store of the bases of `thread`.
    fn base_store(&self, thread: &Subthread) -> WorkspaceStore {
        let folder: PathBuf = self.file_of(thread).with_file_name(BASE_DIR);
        crate::workspace_blobs::store(folder, self.view.workspace_codecs.clone())
    }

    /// Keeps `files` as the base of the next merge of `thread`. `call` is
    /// the key of the merge that took them, or `None` at the start.
    ///
    /// # Errors
    ///
    /// Returns an error when the files or the row cannot be written.
    pub(super) async fn keep_base(
        &self,
        thread: &Subthread,
        stores: &SqliteStores,
        call: Option<&str>,
        files: &Workspace,
    ) -> Result<()> {
        let store = self.base_store(thread);
        let last = base_in(stores, thread.id)?;
        let generation = last.as_ref().map_or(1, |base| base.now.generation + 1);
        let now = store.save(SCOPE, generation, files).await?;
        let base = Base {
            now,
            merged: call.map(|key| {
                let before = last.as_ref().and_then(|base| base.of_call(key));
                (key.to_owned(), before.cloned())
            }),
        };
        stores.set_merge_base(thread.id, &serde_json::to_string(&base)?)?;
        let before = base.merged.iter().filter_map(|(_, before)| before.as_ref());
        let kept: BTreeSet<String> = before.chain([&base.now]).map(WorkspaceRef::key).collect();
        for key in store.blobs().list(SCOPE).await? {
            if !kept.contains(&key)
                && let Err(error) = store.blobs().delete(SCOPE, &key).await
            {
                tracing::debug!(%error, "an old base of a side thread stays");
            }
        }
        Ok(())
    }

    /// The files that the merge of the call `key` starts from. A host that
    /// lost them gives none, so each file that differs is a conflict.
    async fn base_of(
        &self,
        thread: &Subthread,
        stores: &SqliteStores,
        key: &str,
    ) -> Result<Workspace> {
        let base = base_in(stores, thread.id)?;
        let Some(head) = base.as_ref().and_then(|base| base.of_call(key)) else {
            return Ok(Workspace::default());
        };
        let mount = WorkspaceMount {
            scope: String::from(SCOPE),
            head: Some(head.clone()),
            generation: 0,
        };
        Ok(self
            .base_store(thread)
            .load(&mount)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(id = %thread.id, %error, "the start files of a side thread are gone");
                Workspace::default()
            }))
    }
}

/// The two sides of a thread for a merge.
pub(super) struct Sides {
    /// The files of the last merge, or of the start.
    pub(super) base: Workspace,
    /// The files of the thread after its last turn.
    pub(super) thread: Workspace,
}

impl Sides {
    /// The paths that the thread changed, in path order.
    pub(super) fn changed(&self) -> Vec<String> {
        differing(self.base.files(), self.thread.files())
    }
}

/// The paths where `one` and `other` differ, in path order.
pub(super) fn differing(one: &Files, other: &Files) -> Vec<String> {
    one.keys()
        .chain(other.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|path| one.get(*path) != other.get(*path))
        .cloned()
        .collect()
}

/// The files of the main chat after a merge of `thread` into `mine`. A path
/// of `keep_mine` stays as it is there, and one of `take_theirs` becomes the
/// one of the thread.
///
/// # Errors
///
/// Returns the paths that both sides changed in different ways and that no
/// list names. Then nothing merges.
pub(super) fn merged(
    base: &Files,
    mine: &Files,
    thread: &Files,
    keep_mine: &[String],
    take_theirs: &[String],
) -> Result<Files, Vec<String>> {
    let (mut ours, mut theirs) = (mine.clone(), thread.clone());
    let copy = |from: &Files, to: &mut Files, path: &String| match from.get(path) {
        Some(file) => {
            to.insert(path.clone(), file.clone());
        }
        None => {
            to.remove(path);
        }
    };
    for path in keep_mine {
        copy(mine, &mut theirs, path);
    }
    for path in take_theirs {
        copy(thread, &mut ours, path);
    }
    match three_way(base, &ours, &theirs) {
        MergeResult::Clean(files) => Ok(files),
        MergeResult::Conflict(paths) => Err(paths),
    }
}

impl Threads {
    /// The two sides of the thread `id` for a merge by the call `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when no thread has the number, or its files cannot
    /// be read.
    pub(super) async fn sides(&self, id: SubthreadId, key: &str) -> Result<Sides> {
        let (seed, thread, stores) = self.known(id)?;
        let db = self.level(&seed, &thread).await?;
        let view = seed.view_of(&thread, db, &stores);
        let state = view
            .state()
            .context("the thread cannot be read now. Try again later")??;
        let base = seed.base_of(&thread, &stores, key).await?;
        let files = match state {
            Some(state) => view.workspace(Some(state)).await?,
            // No turn ran yet, so the thread changed nothing.
            None => base.clone(),
        };
        Ok(Sides {
            base,
            thread: files,
        })
    }

    /// Notes that the main chat took `files`, the files of the thread `id`,
    /// with the call `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the files or the row cannot be written.
    pub(super) async fn took(&self, id: SubthreadId, key: &str, files: &Workspace) -> Result<()> {
        let (seed, thread, stores) = self.known(id)?;
        seed.keep_base(&thread, &stores, Some(key), files).await
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::WorkspaceFile;

    use super::*;

    fn files(pairs: &[(&str, &str)]) -> Files {
        pairs
            .iter()
            .map(|(path, text)| {
                let file = WorkspaceFile {
                    data: text.as_bytes().to_vec(),
                    executable: false,
                };
                ((*path).to_owned(), file)
            })
            .collect()
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn both_sides_keep_their_changes() {
        let base = files(&[("a", "1"), ("b", "1"), ("gone", "1")]);
        let mine = files(&[("a", "2"), ("b", "1"), ("gone", "1")]);
        let thread = files(&[("a", "1"), ("b", "2"), ("new", "1")]);
        assert_eq!(
            merged(&base, &mine, &thread, &[], &[]).unwrap(),
            files(&[("a", "2"), ("b", "2"), ("new", "1")])
        );
        assert_eq!(differing(&base, &thread), names(&["b", "gone", "new"]));
    }

    #[test]
    fn a_conflict_merges_nothing_until_each_path_has_a_choice() {
        let base = files(&[("a", "1"), ("b", "1"), ("c", "1")]);
        let mine = files(&[("a", "mine"), ("b", "mine"), ("c", "1")]);
        let thread = files(&[("a", "theirs"), ("c", "theirs")]);
        let merge = |keep: &[&str], take: &[&str]| {
            merged(&base, &mine, &thread, &names(keep), &names(take))
        };
        assert_eq!(merge(&[], &[]), Err(names(&["a", "b"])));
        assert_eq!(merge(&["a"], &[]), Err(names(&["b"])));
        assert_eq!(
            merge(&["a"], &["b"]).unwrap(),
            files(&[("a", "mine"), ("c", "theirs")])
        );
        assert_eq!(
            merge(&["b"], &["a"]).unwrap(),
            files(&[("a", "theirs"), ("b", "mine"), ("c", "theirs")])
        );
    }

    #[test]
    fn a_call_that_runs_again_starts_from_the_same_base() {
        let head = |generation| WorkspaceRef {
            digest: String::from("d"),
            bytes: 0,
            files: 0,
            generation,
        };
        let base = Base {
            now: head(2),
            merged: Some((String::from("c1"), Some(head(1)))),
        };
        assert_eq!(base.of_call("c1"), Some(&head(1)));
        assert_eq!(base.of_call("c2"), Some(&head(2)));
        let first = Base {
            merged: Some((String::from("c1"), None)),
            ..base
        };
        assert_eq!(first.of_call("c1"), None);
    }
}
