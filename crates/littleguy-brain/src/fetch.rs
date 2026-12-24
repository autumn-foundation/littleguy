//! The download of one memory backup.
//!
//! zerg gives a short-lived link to one object of a bucket. The link holds
//! a signature, so no error and no log line shows it. The download checks
//! the length and the SHA-256 that the manifest of the replica names, so a
//! cut or changed file never reaches the reader.

use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

use crate::fact::hex;
use crate::warehouse::AgentKey;

/// The longest silence of a download.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The largest backup that a build reads. The restore of a larger one does
/// not fit the memory of a Sprite.
pub const MAX_BACKUP_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// The memory backup of one assistant.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// The assistant.
    pub agent: AgentKey,
    /// A short-lived link to the backup.
    pub url: String,
    /// The SHA-256 of the backup, as lower-case hex.
    pub sha256: String,
    /// The length of the backup, in bytes.
    pub len: u64,
    /// When the assistant shipped it, in epoch milliseconds.
    pub shipped_ms: i64,
}

impl std::fmt::Debug for Source {
    /// The link signs the read of a private memory, so it stays out.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Source")
            .field("agent", &self.agent)
            .field("sha256", &self.sha256)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

/// Why a backup did not arrive.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The link is not https.
    #[error("the link to the backup is not https")]
    Link,
    /// The backup is over [`MAX_BACKUP_BYTES`].
    #[error("the backup has {0} bytes, over the limit of {MAX_BACKUP_BYTES}")]
    TooLarge(u64),
    /// The store refused the link.
    #[error("the store answered {0} for the backup")]
    Status(u16),
    /// The network failed.
    #[error("the backup did not download: {0}")]
    Network(String),
    /// The file is not the one that the manifest names.
    #[error("the backup is not the one that its manifest names")]
    Mismatch,
    /// The disk failed.
    #[error("the backup did not write: {0}")]
    Io(std::io::Error),
}

impl From<std::io::Error> for FetchError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// `error` with no URL.
fn network(error: reqwest::Error) -> FetchError {
    use std::error::Error as _;
    let error = error.without_url();
    let cause = error
        .source()
        .map(|source| format!(": {source}"))
        .unwrap_or_default();
    FetchError::Network(format!("{error}{cause}"))
}

/// Whether a build may read `url`: https, or http on a loopback address for
/// a test.
fn allowed(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost")))
    })
}

/// A client for the downloads. It follows no redirect, so a link reads the
/// one object that zerg signed.
///
/// # Errors
///
/// Returns an error when the TLS setup fails.
pub fn client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(READ_TIMEOUT)
        .build()
}

/// Downloads the backup of `source` to `path`.
///
/// # Errors
///
/// Returns an error when the link, the network or the disk fails, or when
/// the file is not the one that the manifest names.
pub async fn fetch(http: &reqwest::Client, source: &Source, path: &Path) -> Result<(), FetchError> {
    if !allowed(&source.url) {
        return Err(FetchError::Link);
    }
    if source.len > MAX_BACKUP_BYTES {
        return Err(FetchError::TooLarge(source.len));
    }
    let answer = http.get(&source.url).send().await.map_err(network)?;
    if answer.status() != reqwest::StatusCode::OK {
        return Err(FetchError::Status(answer.status().as_u16()));
    }
    let mut file = tokio::fs::File::create(path).await?;
    let mut hash = Sha256::new();
    let mut read = 0_u64;
    let mut body = answer.bytes_stream();
    while let Some(piece) = body.next().await {
        let piece = piece.map_err(network)?;
        read = read.saturating_add(u64::try_from(piece.len()).unwrap_or(u64::MAX));
        if read > source.len {
            return Err(FetchError::Mismatch);
        }
        hash.update(&piece);
        file.write_all(&piece).await?;
    }
    file.flush().await?;
    if read != source.len || hex(&hash.finalize()) != source.sha256 {
        return Err(FetchError::Mismatch);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
