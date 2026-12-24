//! What the build sweep reads of the disk and of a file on Unix.

use std::collections::HashSet;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use super::Space;

/// The space of the file system that holds `path`, and its free inodes when
/// it limits them.
///
/// # Errors
///
/// Returns the error of `statvfs`.
pub fn capacity(path: &Path) -> std::io::Result<(Space, Option<u64>)> {
    let stat = rustix::fs::statvfs(path)?;
    let space = Space {
        total: stat.f_blocks.saturating_mul(stat.f_frsize),
        free: stat.f_bavail.saturating_mul(stat.f_frsize),
    };
    Ok((space, (stat.f_files > 0).then_some(stat.f_favail)))
}

/// The file system that holds `path`, or `None` when it cannot be read.
pub fn disk_of(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|meta| meta.dev())
}

/// The files with more than one link that a measure met.
#[derive(Debug, Default)]
pub struct Linked(HashSet<(u64, u64)>);

impl Linked {
    /// The bytes on the disk of the file of `meta`, or zero for another
    /// link to a file that counted before.
    pub fn bytes_of(&mut self, meta: &Metadata) -> u64 {
        if meta.nlink() <= 1 || self.0.insert((meta.dev(), meta.ino())) {
            meta.blocks().saturating_mul(512)
        } else {
            0
        }
    }
}

/// The later of the change and the read of a file.
pub fn used_ms(meta: &Metadata) -> i64 {
    meta.mtime().max(meta.atime()).saturating_mul(1000)
}

/// The change of a file.
pub fn changed_ms(meta: &Metadata) -> i64 {
    meta.mtime().saturating_mul(1000)
}
