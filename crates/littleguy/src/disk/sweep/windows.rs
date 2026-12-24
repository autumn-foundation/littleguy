//! What the build sweep reads of the disk and of a file on Windows.

use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Component, Path};
use std::time::{SystemTime, UNIX_EPOCH};

use super::Space;

/// The space of the volume that holds `path`. Windows counts no inodes.
///
/// # Errors
///
/// Returns an error when the volume does not answer.
pub fn capacity(path: &Path) -> std::io::Result<(Space, Option<u64>)> {
    let stats = fs4::statvfs(path)?;
    let space = Space {
        total: stats.total_space(),
        free: stats.available_space(),
    };
    Ok((space, None))
}

/// The volume that holds `path`, such as `C:`, or `None` when it cannot be
/// read.
pub fn disk_of(path: &Path) -> Option<OsString> {
    let full = std::fs::canonicalize(path).ok()?;
    match full.components().next()? {
        Component::Prefix(prefix) => Some(prefix.as_os_str().to_ascii_lowercase()),
        _ => None,
    }
}

/// The files that a measure met. The standard library does not tell the
/// links of a file on Windows, so each link counts. A build then looks
/// larger than it is, and a pass that makes room may stop early. The next
/// pass goes on.
#[derive(Debug, Default)]
pub struct Linked(());

impl Linked {
    /// The bytes of the file of `meta`.
    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "the Unix side counts a file once, and both share one signature"
    )]
    pub fn bytes_of(&mut self, meta: &Metadata) -> u64 {
        meta.len()
    }
}

/// `time` in milliseconds after 1970. A time that the system does not tell
/// is zero.
fn millis(time: std::io::Result<SystemTime>) -> i64 {
    time.ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, super::millis)
}

/// The later of the change and the read of a file.
pub fn used_ms(meta: &Metadata) -> i64 {
    millis(meta.modified()).max(millis(meta.accessed()))
}

/// The change of a file.
pub fn changed_ms(meta: &Metadata) -> i64 {
    millis(meta.modified())
}
