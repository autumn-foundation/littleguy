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

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(feature = "research")]
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::{
    AgentError, BoxFuture, DirWorkspaceBlobs, ErrorKind, Workspace, WorkspaceBlobs, WorkspaceMount,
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

/// The store of the harness under `root`, with each snapshot that it loads
/// or saves noted in `newest`.
#[cfg(feature = "research")]
#[must_use]
pub fn followed(root: PathBuf, codecs: PayloadCodecs, newest: Arc<Newest>) -> WorkspaceStore {
    let inner = blobs(root, &codecs, true);
    WorkspaceStore::new(Arc::new(Followed { inner, newest }), codecs)
}

/// Hold both saves and retention: a resumed op may already have saved
/// its snapshot before the hold took effect.
#[derive(Debug, Default)]
pub struct Hold(AtomicBool);

impl Hold {
    /// Stops writes and deletions, or lets them run.
    pub fn set(&self, held: bool) {
        self.0.store(held, Ordering::Release);
    }
}

/// What a file tool says while a [`Hold`] stops each save.
const HELD: &str = "the workspace takes no write now: it holds files of another database that lg \
     could not copy aside. The log of lg says why. Fix that and start lg again";

/// `store` with `codecs`, where `hold` can stop each save.
#[must_use]
pub fn holdable(store: &WorkspaceStore, codecs: PayloadCodecs, hold: Arc<Hold>) -> WorkspaceStore {
    let inner = Arc::clone(store.blobs());
    WorkspaceStore::new(Arc::new(Holdable { inner, hold }), codecs)
}

/// A blob store whose saves a [`Hold`] can stop.
#[derive(Debug)]
struct Holdable {
    inner: Arc<dyn WorkspaceBlobs>,
    hold: Arc<Hold>,
}

impl WorkspaceBlobs for Holdable {
    fn put<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        if self.hold.0.load(Ordering::Acquire) {
            return Box::pin(async { Err(AgentError::new(ErrorKind::Tool, HELD)) });
        }
        self.inner.put(scope, digest, bytes)
    }

    fn get<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AgentError>> {
        self.inner.get(scope, digest)
    }

    fn list<'a>(&'a self, scope: &'a str) -> BoxFuture<'a, Result<Vec<String>, AgentError>> {
        self.inner.list(scope)
    }

    fn delete<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<bool, AgentError>> {
        if self.hold.0.load(Ordering::Acquire) {
            return Box::pin(async { Err(AgentError::new(ErrorKind::Tool, HELD)) });
        }
        self.inner.delete(scope, digest)
    }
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
    WorkspaceStore::new(blobs(root, &codecs, write_back), codecs)
}

/// The snapshots under `root`, each one as `codecs` can read it.
fn blobs(root: PathBuf, codecs: &PayloadCodecs, write_back: bool) -> Arc<dyn WorkspaceBlobs> {
    let folder = Arc::new(DirWorkspaceBlobs::new(root));
    // Without a key, a snapshot is plain and stays plain.
    if codecs.active_codec_id().is_none() {
        return folder;
    }
    Arc::new(Upgrade {
        inner: folder,
        codecs: codecs.clone(),
        write_back,
    })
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

/// The head at `generation` with `digest`. A load reads only the key and
/// checks the digest, so the sizes stay 0.
fn at(generation: u64, digest: &str) -> WorkspaceRef {
    WorkspaceRef {
        digest: digest.to_owned(),
        bytes: 0,
        files: 0,
        generation,
    }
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

/// The generation and the digest of each snapshot in `keys`.
fn snapshots(keys: &[String]) -> impl Iterator<Item = (u64, &str)> {
    keys.iter().filter_map(|key| snapshot_key(key))
}

/// Looks for `head` in `scope` of `store`. `ours` says which digests the
/// run of this assistant recorded.
///
/// A newer snapshot that the run did not record comes from another
/// database (issue #678), so no op resumes with it.
///
/// # Errors
///
/// Returns an error when the store cannot list the scope. Then nothing
/// proves a loss. The same holds for an error of `ours`.
pub async fn find(
    store: &WorkspaceStore,
    scope: &str,
    head: &WorkspaceRef,
    ours: &(impl Fn(&BTreeSet<String>) -> Result<BTreeSet<String>, AgentError> + Sync),
) -> Result<Found, AgentError> {
    let keys = store.blobs().list(scope).await?;
    let present = keys.contains(&head.key());
    let ours = if present {
        BTreeSet::new()
    } else {
        ours(&digests(&keys, head.generation))?
    };
    let newest = snapshots(&keys)
        .filter(|(_, digest)| ours.contains(*digest))
        .map(|(generation, _)| generation)
        .max();
    Ok(Found {
        lost: littleguy_core::lost_workspace::lost(present, head.generation, newest),
        others: snapshots(&keys).next().is_some(),
    })
}

/// The digests of the snapshots in `keys` above the generation `floor`.
fn digests(keys: &[String], floor: u64) -> BTreeSet<String> {
    snapshots(keys)
        .filter(|(generation, _)| *generation > floor)
        .map(|(_, digest)| digest.to_owned())
        .collect()
}

/// What the state of an assistant says about its workspace.
#[derive(Debug, Clone, Copy, Default)]
pub struct Known<'a> {
    /// The head, or `None` for an empty workspace.
    pub head: Option<&'a WorkspaceRef>,
    /// The generation of the state. The op that comes after it saves above
    /// it.
    pub generation: u64,
}

/// Puts the snapshots of this assistant in its own folder `own`, when
/// another folder of `others` holds them. Returns how many it copied.
///
/// Before issue #678, each database in a folder kept its snapshots in one
/// `workspace/`. A database can also get a new name. The digest names the
/// bytes of a snapshot, so a snapshot with the digest of the head is the
/// head, whatever folder it is in. The newer snapshots that `ours` finds
/// come too: an op that a stop cut resumes with them. The other folders do
/// not change.
///
/// The head comes last, so a head in `own` says that the copy is complete.
/// A copy that a stop cut starts again at the next start. With no head, the
/// newest snapshot comes first, because an op resumes with that one.
///
/// # Errors
///
/// Returns an error when a snapshot cannot be read or written.
pub async fn bring(
    own: &Path,
    others: &[PathBuf],
    scope: &str,
    known: Known<'_>,
    ours: &(impl Fn(&BTreeSet<String>) -> Result<BTreeSet<String>, AgentError> + Sync),
) -> Result<usize, AgentError> {
    let target = DirWorkspaceBlobs::new(own.to_path_buf());
    let own_keys = target.list(scope).await?;
    let head = known.head.filter(|head| !own_keys.contains(&head.key()));
    let fresh = snapshots(&own_keys).next().is_none();
    if head.is_none() && (known.head.is_some() || !fresh) {
        return Ok(0);
    }
    let mut from = None;
    let mut newer = Vec::new();
    // The own folder comes first: it can hold the bytes of the head at
    // another generation.
    let folders = std::iter::once(own).chain(others.iter().map(PathBuf::as_path));
    for folder in folders {
        let source = DirWorkspaceBlobs::new(folder.to_path_buf());
        let keys = source.list(scope).await?;
        if from.is_none()
            && let Some(wanted) = head
            && let Some(key) = keys
                .iter()
                .find(|key| snapshot_key(key).is_some_and(|(_, digest)| digest == wanted.digest))
        {
            from = Some((source.clone(), key.clone(), wanted.key()));
        }
        let found = digests(&keys, known.generation);
        if found.is_empty() {
            continue;
        }
        let ours = ours(&found)?;
        for key in &keys {
            if let Some((generation, digest)) = snapshot_key(key)
                && generation > known.generation
                && ours.contains(digest)
                && !own_keys.contains(key)
            {
                newer.push((generation, source.clone(), key.clone()));
            }
        }
    }
    newer.sort_by_key(|(generation, ..)| std::cmp::Reverse(*generation));
    let wanted = newer
        .into_iter()
        .map(|(_, source, key)| (source, key.clone(), key))
        .chain(from);
    let mut copied = 0;
    for (source, key, to) in wanted {
        if let Some(bytes) = source.get(scope, &key).await? {
            target.put(scope, &to, bytes).await?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// The newest generation to spare. With a head, keep every other key:
/// even an identical digest at another generation can serve another
/// database. Without a head, consult the run as before.
///
/// # Errors
///
/// Returns an error when the folder cannot be listed, or `ours` fails.
pub async fn foreign(
    root: &Path,
    scope: &str,
    head: Option<&WorkspaceRef>,
    ours: &(impl Fn(&BTreeSet<String>) -> Result<BTreeSet<String>, AgentError> + Sync),
) -> Result<Option<u64>, AgentError> {
    let keys = DirWorkspaceBlobs::new(root.to_path_buf())
        .list(scope)
        .await?;
    if let Some(head) = head {
        return Ok(snapshots(&keys)
            .filter(|&(generation, digest)| generation != head.generation || digest != head.digest)
            .map(|(generation, _)| generation)
            .max());
    }
    let all = digests(&keys, 0);
    if all.is_empty() {
        return Ok(None);
    }
    let ours = ours(&all)?;
    Ok(snapshots(&keys)
        .filter(|(_, digest)| !ours.contains(*digest))
        .map(|(generation, _)| generation)
        .max())
}

/// Copies each snapshot of `scope` in `store` to a store under `aside`,
/// with the same layout. Returns how many it copied. A snapshot that
/// `aside` holds already must load with the expected digest.
///
/// # Errors
///
/// Returns an error when a snapshot cannot be read or written.
pub async fn copy_aside(
    store: &WorkspaceStore,
    scope: &str,
    aside: PathBuf,
    codecs: PayloadCodecs,
) -> Result<usize, AgentError> {
    let backup = reader(aside.clone(), codecs);
    let target = DirWorkspaceBlobs::new(aside);
    let held = target.list(scope).await?;
    let mut copied = 0;
    for key in store.blobs().list(scope).await? {
        let Some((generation, digest)) = snapshot_key(&key) else {
            continue;
        };
        if held.contains(&key) {
            backup
                .load(&WorkspaceMount {
                    scope: scope.to_owned(),
                    head: Some(at(generation, digest)),
                    generation: 0,
                })
                .await?;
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
    let mount = |head: Option<WorkspaceRef>| WorkspaceMount {
        scope: scope.to_owned(),
        head,
        generation: 0,
    };
    let Some(head) = head else {
        return Ok(store.load(&mount(None)).await?);
    };
    let mut wanted = head.clone();
    for _ in 0..LOOKS {
        let failed = match store.load(&mount(Some(wanted.clone()))).await {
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
                wanted = at(generation, digest);
            }
            _ => tokio::time::sleep(LOOK_PAUSE).await,
        }
    }
    anyhow::bail!(GONE)
}

/// The snapshot that the running op of the assistant works on.
///
/// The state of the assistant names a snapshot only after the op ends, so
/// a source run of the op cannot ask it. The engine loads the head before
/// each file call and saves the new head after a change. So the last
/// snapshot that it loaded or saved is the head now.
#[cfg(feature = "research")]
#[derive(Debug, Default)]
pub struct Newest(std::sync::Mutex<Option<(String, String)>>);

/// What a source run reads when a restart cut an op that saved its files
/// more than once. No record says which snapshot is the newest.
#[cfg(feature = "research")]
const UNSURE: &str = "the workspace files cannot be read in this run, because lg restarted in the \
     middle of the work. The assistant can read one file itself and then sweep again";

#[cfg(feature = "research")]
impl Newest {
    /// Notes `key` of `scope`, when it names a snapshot.
    fn note(&self, scope: &str, key: &str) {
        if snapshot_key(key).is_some() {
            let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            *last = Some((scope.to_owned(), key.to_owned()));
        }
    }

    /// The noted key of `scope`.
    fn noted(&self, scope: &str) -> Option<String> {
        let last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        last.as_ref()
            .filter(|(of, _)| of == scope)
            .map(|(_, key)| key.clone())
    }

    /// The workspace of `scope` in `store` as it is now. With no note, such
    /// as after a start, it is the one snapshot of the newest generation,
    /// because the end of an op deletes the others. With no snapshot, the
    /// workspace is empty.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read, or when two snapshots
    /// can be the newest.
    pub async fn load(&self, store: &WorkspaceStore, scope: &str) -> Result<Workspace, AgentError> {
        let keys = store.blobs().list(scope).await?;
        let noted = self.noted(scope).filter(|key| keys.contains(key));
        let keys = noted.map_or(keys, |key| vec![key]);
        let found: Vec<(u64, &str)> = keys.iter().filter_map(|key| snapshot_key(key)).collect();
        let newest = found.iter().map(|(generation, _)| *generation).max();
        let mut heads = found
            .into_iter()
            .filter(|(generation, _)| Some(*generation) == newest);
        let head = heads
            .next()
            .map(|(generation, digest)| at(generation, digest));
        if heads.next().is_some() {
            return Err(AgentError::new(ErrorKind::Tool, UNSURE));
        }
        let mount = WorkspaceMount {
            scope: scope.to_owned(),
            head,
            generation: 0,
        };
        store.load(&mount).await
    }
}

/// A blob store that notes each snapshot that it loads or saves.
#[cfg(feature = "research")]
#[derive(Debug)]
struct Followed {
    inner: Arc<dyn WorkspaceBlobs>,
    newest: Arc<Newest>,
}

#[cfg(feature = "research")]
impl WorkspaceBlobs for Followed {
    fn put<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            self.inner.put(scope, digest, bytes).await?;
            self.newest.note(scope, digest);
            Ok(())
        })
    }

    fn get<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AgentError>> {
        Box::pin(async move {
            let found = self.inner.get(scope, digest).await?;
            if found.is_some() {
                self.newest.note(scope, digest);
            }
            Ok(found)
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
