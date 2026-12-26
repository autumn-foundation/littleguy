//! The store of the workspace snapshots, and the upgrade of the plain ones
//! (ADR `the-workspace-is-encrypted-at-rest`).
//!
//! With keyed codecs, the engine encrypts each new snapshot. It refuses a
//! snapshot that is not a codec envelope, and each snapshot from before the
//! key is plain. So [`Upgrade`] stands between the engine and the folder: it
//! gives the engine the envelope of a plain snapshot.
//!
//! The key of a snapshot is the digest of its plain bytes, so an upgraded
//! snapshot keeps its key. The engine checks that digest after it decodes,
//! so a changed plain file does not load.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::{
    AgentError, BoxFuture, DirWorkspaceBlobs, Workspace, WorkspaceBlobs, WorkspaceMount,
    WorkspaceRef, WorkspaceStore,
};

/// What a page says when the files are gone and `lg` still runs.
pub const GONE: &str = "the saved files of this workspace are gone from the disk. \
     The next start of lg gives the assistant an empty workspace";

/// How often a page looks again while the engine deletes old snapshots.
const LOOKS: u32 = 10;

/// The pause between two looks.
const LOOK_PAUSE: Duration = Duration::from_millis(50);

/// The store of the harness under `root`. It replaces a plain snapshot on
/// disk with its envelope when it reads one.
#[must_use]
pub fn store(root: PathBuf, codecs: PayloadCodecs) -> WorkspaceStore {
    open(root, codecs, true)
}

/// The store of the pages of the owner under `root`. It reads a plain
/// snapshot too, but it writes nothing.
///
/// A page reads beside the job loop. The retention of a finished op can
/// delete a snapshot during that read, and a write would bring it back.
#[must_use]
pub fn reader(root: PathBuf, codecs: PayloadCodecs) -> WorkspaceStore {
    open(root, codecs, false)
}

fn open(root: PathBuf, codecs: PayloadCodecs, write_back: bool) -> WorkspaceStore {
    let folder = Arc::new(DirWorkspaceBlobs::new(root));
    // Without a key, a snapshot is plain and stays plain.
    if codecs.active_codec_id().is_none() {
        return WorkspaceStore::new(folder, codecs);
    }
    let blobs = Upgrade {
        inner: folder,
        codecs: codecs.clone(),
        write_back,
    };
    WorkspaceStore::new(Arc::new(blobs), codecs)
}

/// The generation and the digest in `key`, the key of a snapshot
/// ([`WorkspaceRef::key`]). A reset marker and a scratch name are `None`.
fn snapshot_key(key: &str) -> Option<(u64, &str)> {
    let (generation, digest) = key.split_once('-')?;
    let hex = |text: &str, len: usize| {
        text.len() == len && text.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    if !hex(generation, 16) || !hex(digest, 64) {
        return None;
    }
    Some((u64::from_str_radix(generation, 16).ok()?, digest))
}

/// The generation of `name`, a file that a backup of the workspace keeps: a
/// snapshot or a reset marker. A scratch name is `None`.
#[cfg(feature = "durability")]
pub fn kept_generation(name: &str) -> Option<u64> {
    if let Some((generation, _)) = snapshot_key(name) {
        return Some(generation);
    }
    let generation = name.strip_suffix("-reset")?;
    if generation.len() != 16 || !generation.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(generation, 16).ok()
}

/// What the store holds of the scope of one head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    /// Whether the start clears the workspace (`lost_workspace::lost`).
    pub lost: bool,
    /// Whether the store holds a snapshot of the scope.
    pub others: bool,
}

/// Looks for `head` in `scope` of `store`.
///
/// # Errors
///
/// Returns an error when the store cannot list the scope. Then nothing
/// proves a loss.
pub async fn find(
    store: &WorkspaceStore,
    scope: &str,
    head: &WorkspaceRef,
) -> Result<Found, AgentError> {
    let keys = store.blobs().list(scope).await?;
    let newest = keys
        .iter()
        .filter_map(|key| snapshot_key(key))
        .map(|(generation, _)| generation)
        .max();
    Ok(Found {
        lost: littleguy_core::lost_workspace::lost(
            keys.contains(&head.key()),
            head.generation,
            newest,
        ),
        others: newest.is_some(),
    })
}

/// Copies each snapshot of `scope` in `store` to a store under `aside`,
/// with the same layout. Returns how many it copied.
///
/// # Errors
///
/// Returns an error when a snapshot cannot be read or written.
pub async fn copy_aside(
    store: &WorkspaceStore,
    scope: &str,
    aside: PathBuf,
) -> Result<usize, AgentError> {
    let target = DirWorkspaceBlobs::new(aside);
    let mut copied = 0;
    for key in store.blobs().list(scope).await? {
        if snapshot_key(&key).is_none() {
            continue;
        }
        if let Some(bytes) = store.blobs().get(scope, &key).await? {
            target.put(scope, &key, bytes).await?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// The workspace at `head`, for a page of the owner.
///
/// The end of an op deletes the older snapshots, and only then commits the
/// state that names the new one. The steps between can take minutes, such
/// as a consolidation of the memory. A page that reads the state in that
/// gap has a head that is gone. The one newer snapshot is then the head
/// that the op commits, so the page shows that one. While the deletion
/// still runs there can be more than one, so the page looks again.
///
/// # Errors
///
/// Returns an error when the store cannot read, or when the files are gone.
pub async fn page(
    store: &WorkspaceStore,
    scope: &str,
    head: Option<WorkspaceRef>,
) -> anyhow::Result<Workspace> {
    let at = |head: Option<WorkspaceRef>| WorkspaceMount {
        scope: scope.to_owned(),
        head,
        generation: 0,
    };
    let Some(head) = head else {
        return Ok(store.load(&at(None)).await?);
    };
    let mut wanted = head.clone();
    for _ in 0..LOOKS {
        let failed = match store.load(&at(Some(wanted.clone()))).await {
            Ok(workspace) => return Ok(workspace),
            Err(failed) => failed,
        };
        let keys = store.blobs().list(scope).await?;
        if keys.contains(&wanted.key()) {
            // The snapshot is there, so the read failed for another reason.
            return Err(failed.into());
        }
        let newer: Vec<(u64, &str)> = keys
            .iter()
            .filter_map(|key| snapshot_key(key))
            .filter(|(generation, _)| *generation > head.generation)
            .collect();
        match newer[..] {
            [] => break,
            [(generation, digest)] => {
                // The load reads only the key and checks the digest.
                wanted = WorkspaceRef {
                    digest: digest.to_owned(),
                    bytes: 0,
                    files: 0,
                    generation,
                };
            }
            _ => tokio::time::sleep(LOOK_PAUSE).await,
        }
    }
    anyhow::bail!(GONE)
}

/// A blob store that reads a plain snapshot as an envelope of `codecs`.
#[derive(Debug)]
struct Upgrade {
    inner: Arc<dyn WorkspaceBlobs>,
    codecs: PayloadCodecs,
    /// Whether a read replaces the plain snapshot in `inner`.
    write_back: bool,
}

impl Upgrade {
    /// The envelope of `bytes`, or `None` when they are not a plain
    /// snapshot. The engine writes a plain snapshot as one JSON string and
    /// an envelope as a JSON object, so the first byte tells them apart.
    fn envelope(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        if bytes.first() != Some(&b'"') {
            return None;
        }
        let plain: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        let sealed = self.codecs.encode_payload(&plain).ok()?;
        serde_json::to_vec(&sealed).ok()
    }
}

impl WorkspaceBlobs for Upgrade {
    fn put<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.inner.put(scope, digest, bytes)
    }

    fn get<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AgentError>> {
        Box::pin(async move {
            let Some(bytes) = self.inner.get(scope, digest).await? else {
                return Ok(None);
            };
            let Some(sealed) = self.envelope(&bytes) else {
                return Ok(Some(bytes));
            };
            if self.write_back {
                // The read has its bytes, so a full disk does not fail it.
                // The next read tries again.
                match self.inner.put(scope, digest, sealed.clone()).await {
                    Ok(()) => tracing::info!("a plain workspace snapshot is now encrypted"),
                    Err(error) => {
                        tracing::warn!(%error, "a plain workspace snapshot stays plain");
                    }
                }
            }
            Ok(Some(sealed))
        })
    }

    fn list<'a>(&'a self, scope: &'a str) -> BoxFuture<'a, Result<Vec<String>, AgentError>> {
        self.inner.list(scope)
    }

    fn delete<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<bool, AgentError>> {
        self.inner.delete(scope, digest)
    }
}

#[cfg(test)]
mod tests;
