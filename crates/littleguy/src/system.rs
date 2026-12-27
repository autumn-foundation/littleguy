//! The small parts of `lg` that differ between Unix and Windows (ADR
//! `lg-runs-on-windows`): who runs it, private files, the disk, and how it
//! stops itself. The socket is in [`crate::local`].
//!
//! Windows has no file modes. A new file there takes the access list of
//! its folder, and the default folders of `lg` are in the profile of the
//! user, which other users cannot open. So the functions that set a mode do
//! nothing on Windows.

use std::fs::{DirBuilder, OpenOptions};
use std::path::Path;

/// The uid of the user that runs this process. Windows has none, and its
/// pipe lets in the owner only, so there it is always 0.
#[cfg(unix)]
#[must_use]
pub fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// The uid of the user that runs this process. Windows has none, and its
/// pipe lets in the owner only, so there it is always 0.
#[cfg(windows)]
#[must_use]
pub const fn uid() -> u32 {
    0
}

/// A file that `options` makes is private: mode 0600.
#[cfg(unix)]
pub fn private_file(options: &mut OpenOptions) -> &mut OpenOptions {
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600)
}

/// A file that `options` makes takes the access list of its folder.
#[cfg(windows)]
pub const fn private_file(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// A builder of private folders: mode 0700.
#[cfg(unix)]
#[must_use]
pub fn private_dir() -> DirBuilder {
    let mut builder = DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// A builder of folders that take the access list of their parent.
#[cfg(windows)]
#[must_use]
pub fn private_dir() -> DirBuilder {
    DirBuilder::new()
}

/// Takes the bits of the group and of other users from `path`, whose
/// metadata is `meta`.
///
/// # Errors
///
/// Returns an error when the mode cannot be set.
#[cfg(unix)]
pub fn close(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = meta.permissions().mode();
    // The six low bits are those of the group and of other users.
    if mode.trailing_zeros() >= 6 {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o700))
}

/// Leaves `path` with the access list of its folder.
///
/// # Errors
///
/// None. The Unix side can fail.
#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix side can fail, and both share one signature"
)]
pub const fn close(_path: &Path, _meta: &std::fs::Metadata) -> std::io::Result<()> {
    Ok(())
}

/// Syncs the names in `folder`, so a rename in it lasts.
///
/// # Errors
///
/// Returns an error when the folder does not open or sync.
#[cfg(all(unix, any(feature = "sealed-keys", feature = "durability")))]
pub fn sync_folder(folder: &Path) -> std::io::Result<()> {
    std::fs::File::open(folder)?.sync_all()
}

/// Windows opens no folder as a file. NTFS keeps its names in its own
/// journal.
///
/// # Errors
///
/// None. The Unix side can fail.
#[cfg(all(windows, any(feature = "sealed-keys", feature = "durability")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix side can fail, and both share one signature"
)]
pub const fn sync_folder(_folder: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Asks this process to stop, as `SIGTERM` does: the pages and the daemon
/// stop, and the durable files ship and close.
#[cfg(unix)]
pub fn stop_self() {
    if let Err(error) =
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)
    {
        tracing::error!(%error, "lg serve could not stop itself");
    }
}

/// The request of [`stop_self`]. Windows has no `SIGTERM`, so the app waits
/// for this one too.
#[cfg(windows)]
static STOP: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Asks this process to stop, as Ctrl-C does: the pages and the daemon
/// stop, and the durable files ship and close.
#[cfg(windows)]
pub fn stop_self() {
    STOP.notify_one();
}

/// Ends when [`stop_self`] asked for a stop. On Unix it never ends, because
/// the app itself waits for the signal.
#[cfg(unix)]
pub async fn stop_asked() {
    std::future::pending::<()>().await;
}

/// Ends when [`stop_self`] asked for a stop.
#[cfg(windows)]
pub async fn stop_asked() {
    STOP.notified().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_folder_and_file_open_for_their_owner() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("private");
        private_dir().create(&folder).unwrap();
        let file = folder.join("file");
        private_file(OpenOptions::new().write(true).create_new(true))
            .open(&file)
            .unwrap();
        close(&file, &std::fs::metadata(&file).unwrap()).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"");
    }

    /// A start that fails, a fenced host and a handoff stop `lg serve` this
    /// way. The ask holds, also when it comes before the wait.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_ask_to_stop_arrives() {
        stop_self();
        tokio::time::timeout(std::time::Duration::from_secs(5), stop_asked())
            .await
            .unwrap();
    }
}
