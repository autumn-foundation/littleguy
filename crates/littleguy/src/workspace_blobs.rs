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

use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::{
    AgentError, BoxFuture, DirWorkspaceBlobs, WorkspaceBlobs, WorkspaceStore,
};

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
