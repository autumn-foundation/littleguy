//! The files of a checkout, as the daemon reads and writes them (ADR
//! `coding-in-a-project`).
//!
//! A path is relative to the checkout. The daemon refuses a path that
//! leaves it, names the git folder, or passes a link. The checkout holds
//! no link that git made, since each project sets `core.symlinks=false`,
//! but code in a later run could make one. So each part of the path is
//! checked with `symlink_metadata`.

use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _};
use std::path::{Path, PathBuf};

use littleguy_core::patch_path::is_tree_path;

use crate::patches::edit::{BaseFile, Change};

/// The most bytes of one file that a read returns.
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// The most entries of one folder that a read lists.
pub const MAX_LIST: usize = 500;

/// Whether a read may name `path`. A read may also name a file under
/// `.github/`, in upper or lower case. No edit may write such a file. The
/// empty path is the checkout.
#[must_use]
pub const fn readable(path: &str) -> bool {
    path.is_empty() || is_tree_path(path)
}

/// The full path of `path` in `root`, when no part of it is a link.
///
/// # Errors
///
/// Returns why the path is refused.
pub fn inside(root: &Path, path: &str) -> Result<PathBuf, String> {
    let mut full = root.to_path_buf();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        full.push(part);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "`{path}` passes a link, which a project never follows"
                ));
            }
            Ok(_) => {}
            // The rest does not exist yet, so no part of it is a link.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("`{path}` does not read: {error}")),
        }
    }
    let mut whole = root.to_path_buf();
    whole.extend(path.split('/').filter(|part| !part.is_empty()));
    Ok(whole)
}

/// What a read found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// A file: its text from `offset`, and whether more follows.
    File {
        /// The text.
        text: String,
        /// The size of the file in bytes.
        size: u64,
        /// Whether the file goes on past the text.
        more: bool,
    },
    /// A folder: its entries, a folder with a trailing `/`.
    Folder {
        /// The entries, sorted.
        entries: Vec<String>,
        /// Whether the folder holds more than [`MAX_LIST`].
        more: bool,
    },
}

/// Reads `path` in `root` from byte `offset`.
///
/// # Errors
///
/// Returns why the path does not read.
pub fn read(root: &Path, path: &str, offset: u64) -> Result<Read, String> {
    if !readable(path) {
        return Err(format!(
            "`{path}` is not a path of the checkout: relative, with `/`, and no `..` or `.git`"
        ));
    }
    let full = inside(root, path)?;
    let meta = std::fs::symlink_metadata(&full).map_err(|e| format!("`{path}`: {e}"))?;
    if meta.is_dir() {
        let mut entries: Vec<String> = std::fs::read_dir(&full)
            .map_err(|e| format!("`{path}`: {e}"))?
            .filter_map(Result::ok)
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => format!("{name}/"),
                    _ => name,
                }
            })
            .collect();
        entries.sort();
        let more = entries.len() > MAX_LIST;
        entries.truncate(MAX_LIST);
        return Ok(Read::Folder { entries, more });
    }
    // Only the window is read, so a large file costs no more memory than
    // a small one.
    let size = meta.len();
    let start = offset.min(size);
    let mut file = std::fs::File::open(&full).map_err(|e| format!("`{path}`: {e}"))?;
    file.seek(std::io::SeekFrom::Start(start))
        .map_err(|e| format!("`{path}`: {e}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("`{path}`: {e}"))?;
    let end = start.saturating_add(bytes.len() as u64);
    let mut slice = bytes.as_slice();
    // A cut in the middle of a character ends the text before it.
    let text = loop {
        match std::str::from_utf8(slice) {
            Ok(text) => break text.to_owned(),
            Err(error) if error.error_len().is_none() && end < size => {
                slice = &slice[..error.valid_up_to()];
            }
            Err(_) => return Err(format!("`{path}` is not UTF-8 text")),
        }
    };
    let more = start.saturating_add(text.len() as u64) < size;
    Ok(Read::File { text, size, more })
}

/// The text of each file of `paths` in `root`, as an edit reads it.
///
/// # Errors
///
/// Returns why a path does not read.
pub fn base_files<'a>(
    root: &Path,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<String, BaseFile>, String> {
    let mut files = BTreeMap::new();
    for path in paths {
        if files.contains_key(path) {
            continue;
        }
        let full = inside(root, path)?;
        let file = match std::fs::read(&full) {
            Ok(bytes) => Some(String::from_utf8(bytes).map_err(|_| ())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("`{path}`: {error}")),
        };
        files.insert(path.to_owned(), file);
    }
    Ok(files)
}

/// Why a batch did not write.
#[derive(Debug, thiserror::Error)]
#[error("{why}")]
pub struct WriteError {
    /// The reason.
    pub why: String,
    /// Whether a write or a delete was tried. The files go back as they
    /// were, but that is best effort.
    pub touched: bool,
}

/// Writes `changes` to `root`: a new text, or a delete. All or none: a
/// path that is also the folder of another path is refused before any
/// write, and a write that fails puts back the files written before it.
///
/// # Errors
///
/// Returns why a file did not write, and whether the call touched the
/// checkout before that.
pub fn write(root: &Path, changes: &[Change]) -> Result<(), WriteError> {
    let written: std::collections::BTreeSet<&str> = changes
        .iter()
        .filter(|change| change.after.is_some())
        .map(|change| change.path.as_str())
        .collect();
    for path in &written {
        let mut folder = Path::new(path).parent();
        while let Some(dir) = folder.filter(|dir| !dir.as_os_str().is_empty()) {
            if dir.to_str().is_some_and(|dir| written.contains(dir)) {
                return Err(WriteError {
                    why: format!("`{}` is a file and the folder of `{path}`", dir.display()),
                    touched: false,
                });
            }
            folder = dir.parent();
        }
    }
    let mut before: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let mut made: Vec<PathBuf> = Vec::new();
    for change in changes {
        if let Err(why) = write_one(root, change, &mut before, &mut made) {
            undo(&before, &made);
            let touched = !(before.is_empty() && made.is_empty());
            return Err(WriteError { why, touched });
        }
    }
    Ok(())
}

/// Writes one change, and notes what it replaces and the folders it makes.
fn write_one(
    root: &Path,
    change: &Change,
    before: &mut Vec<(PathBuf, Option<Vec<u8>>)>,
    made: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let full = inside(root, &change.path)?;
    let old = match std::fs::read(&full) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("`{}`: {error}", change.path)),
    };
    let Some(text) = &change.after else {
        before.push((full.clone(), old));
        return std::fs::remove_file(&full).map_err(|e| format!("`{}`: {e}", change.path));
    };
    if let Some(parent) = full.parent() {
        let mut missing = Vec::new();
        let mut dir = Some(parent);
        while let Some(folder) = dir.filter(|folder| !folder.exists()) {
            missing.push(folder.to_path_buf());
            dir = folder.parent();
        }
        // The note comes first: a failure can leave some of the folders.
        made.extend(missing.into_iter().rev());
        std::fs::create_dir_all(parent).map_err(|e| format!("`{}`: {e}", change.path))?;
    }
    // A parent made just now holds no link, but check again.
    inside(root, &change.path)?;
    before.push((full.clone(), old));
    std::fs::write(&full, text).map_err(|e| format!("`{}`: {e}", change.path))?;
    Ok(())
}

/// Puts back the files of `before` and removes the folders of `made`, last
/// first. It is best effort: the error that led here is the one returned.
fn undo(before: &[(PathBuf, Option<Vec<u8>>)], made: &[PathBuf]) {
    for (path, old) in before.iter().rev() {
        let _ = old.as_ref().map_or_else(
            || std::fs::remove_file(path),
            |bytes| std::fs::write(path, bytes),
        );
    }
    for dir in made.iter().rev() {
        let _ = std::fs::remove_dir(dir);
    }
}
