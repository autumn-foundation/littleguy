//! Small file helpers for the raw turns of [`ClaudeModel`](crate::ClaudeModel).
//!
//! A turn file is a cache of blocks that the API wants back. A lost file
//! costs a replay, not data. So the helpers write through a rename and
//! refuse a symlink, and the reader turns every failure into a miss.
//! [`prune`] removes the files that nothing replays any more.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

/// The SHA-256 of `key`, in hex.
pub fn hashed(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

/// `bytes` in lower-case hex.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// A running SHA-256 over pieces, one after another. A clone carries the
/// state, so the digest after each piece costs no second pass.
#[derive(Debug, Clone, Default)]
pub struct Chain(Sha256);

impl Chain {
    /// Add `piece` to the chain.
    pub fn push(&mut self, piece: &[u8]) {
        self.0.update(piece);
    }

    /// The digest of every piece so far, in hex.
    pub fn digest(&self) -> String {
        hex(&self.0.clone().finalize())
    }
}

/// Remove each turn file and each scratch file in `dir` that changed
/// before `now - max_age`. Return how many went.
///
/// Only a regular file whose name ends in `.json` or `.tmp` goes. A
/// symlink, a directory and every other file stay. A file that cannot go
/// stays too: a lost turn costs a replay, and a kept one costs disk.
///
/// # Errors
///
/// Returns an error when `dir` cannot be listed. A missing directory has
/// nothing to prune.
pub fn prune(dir: &Path, max_age: Duration, now: SystemTime) -> std::io::Result<usize> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let Some(cutoff) = now.checked_sub(max_age) else {
        return Ok(0);
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let ours = path
            .extension()
            .is_some_and(|ext| ext == "json" || ext == "tmp");
        let old = std::fs::symlink_metadata(&path).is_ok_and(|meta| {
            meta.file_type().is_file() && meta.modified().is_ok_and(|at| at < cutoff)
        });
        if ours && old && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The bytes of the regular file at `path`, or `None` when it does not
/// exist.
///
/// # Errors
///
/// Returns an error when `path` is a symlink or not a regular file, or a
/// read fails.
pub fn read_regular(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    std::fs::read(path).map(Some)
}

/// Make `dir` for the turn files, with mode 0700. A turn holds what the
/// assistant says to the owner, so no other user reads it. An old folder
/// that is open to others loses the bits of the group and of other users.
/// Windows has no modes: there the folder takes the access list of its
/// parent.
///
/// # Errors
///
/// Returns an error when the directory cannot be made or its mode cannot
/// be set.
pub fn private_dir(dir: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot create {}: {e}", dir.display());
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(failed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir).map_err(failed)?.permissions().mode();
        if mode & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & 0o700))
                .map_err(failed)?;
        }
    }
    Ok(())
}

/// Write `bytes` to `path` through a scratch file and a rename.
///
/// The scratch file is new. An old file or a symlink at its name is removed
/// first, so a planted link cannot redirect the write. The data is synced
/// before the rename, and the directory after it.
///
/// # Errors
///
/// Returns an error when a write or the rename fails.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    // Two threads of one process get two scratch names.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let scratch = path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let failed = |e: std::io::Error| {
        let _ = std::fs::remove_file(&scratch);
        format!("cannot write {}: {e}", path.display())
    };
    let _ = std::fs::remove_file(&scratch);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&scratch)
        .map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    drop(file);
    std::fs::rename(&scratch, path).map_err(failed)?;
    if let Some(dir) = path.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_is_hex_sha256() {
        assert_eq!(
            hashed("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_written_file_reads_back_and_a_missing_one_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        assert_eq!(read_regular(&path).unwrap(), None);
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(read_regular(&path).unwrap(), Some(b"two".to_vec()));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_or_a_directory_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"secret").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_regular(&link).is_err());
        assert!(read_regular(dir.path()).is_err());
    }

    #[test]
    fn a_chain_digest_is_the_hash_of_its_pieces_so_far() {
        let mut chain = Chain::default();
        assert_eq!(chain.digest(), hashed(""));
        chain.push(b"ab");
        let after_ab = chain.digest();
        chain.push(b"c");
        assert_eq!(after_ab, hashed("ab"));
        assert_eq!(chain.digest(), hashed("abc"));
    }

    /// A file at `path` with `bytes`, last changed `age` ago.
    #[cfg(unix)]
    fn aged(path: &Path, age: Duration) {
        let file = std::fs::File::create(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn pruning_removes_only_old_turn_files() {
        let dir = tempfile::tempdir().unwrap();
        let week = Duration::from_hours(7 * 24);
        let old = week + Duration::from_secs(60);
        let fresh = Duration::from_secs(60);
        aged(&dir.path().join("old.json"), old);
        aged(&dir.path().join(".old.json.1.0.tmp"), old);
        aged(&dir.path().join("new.json"), fresh);
        aged(&dir.path().join("notes.txt"), old);
        std::fs::create_dir(dir.path().join("sub.json")).unwrap();
        let target = dir.path().join("notes.txt");
        std::os::unix::fs::symlink(&target, dir.path().join("link.json")).unwrap();
        let removed = prune(dir.path(), week, SystemTime::now()).unwrap();
        assert_eq!(removed, 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["link.json", "new.json", "notes.txt", "sub.json"]);
        // A missing directory has nothing to prune.
        assert_eq!(
            prune(&dir.path().join("none"), week, SystemTime::now()).unwrap(),
            0
        );
        // A file that is not a directory cannot be listed.
        assert!(prune(&target, week, SystemTime::now()).is_err());
    }

    #[test]
    fn a_path_with_no_file_name_is_an_error() {
        assert!(write_atomic(Path::new("/"), b"x").is_err());
    }

    #[test]
    fn a_write_into_a_missing_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no").join("t.json");
        assert!(
            write_atomic(&path, b"x")
                .unwrap_err()
                .contains("cannot write")
        );
    }
}
