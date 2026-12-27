//! A workspace whose files are gone from the disk, end to end on the
//! daemon (ADR `a-lost-workspace-starts-empty`, issue #677).

use std::path::PathBuf;

use super::*;

fn open(db: &Path) -> Daemon {
    Daemon::open(db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap()
}

/// The paths on the Files page, or the words of its error.
async fn paths(daemon: &mut Daemon) -> Result<Vec<String>, String> {
    match daemon.handle_request(UID, Request::Workspace).await {
        Response::Workspace { files } => Ok(files.into_iter().map(|file| file.path).collect()),
        Response::Error { message } => Err(message),
        _ => panic!("the response is not the workspace"),
    }
}

async fn save(daemon: &mut Daemon, id: &str, path: &str) {
    let saved = daemon
        .handle_request(UID, request(id, &format!("save {path} tea")))
        .await;
    assert_eq!(reply_text(&saved), "noted");
}

/// The one snapshot of the workspace beside `db`.
fn snapshot(db: &Path) -> PathBuf {
    let found: Vec<_> = std::fs::read_dir(crate::tools::workspace_for(db))
        .unwrap()
        .flat_map(|scope| std::fs::read_dir(scope.unwrap().path()).unwrap())
        .map(|file| file.unwrap().path())
        .filter(|path| !path.to_string_lossy().ends_with("-reset"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_home_on_a_new_disk_starts_with_an_empty_workspace_that_works() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    save(&mut open(&db), "w-1", "a.md").await;
    std::fs::remove_dir_all(crate::tools::workspace_for(&db)).unwrap();

    let mut daemon = open(&db);
    assert_eq!(
        paths(&mut daemon).await,
        Err(String::from(crate::workspace_blobs::GONE)),
        "the page says what is wrong"
    );
    daemon.know_marks().await.unwrap();
    save(&mut daemon, "w-2", "b.md").await;
    assert_eq!(paths(&mut daemon).await, Ok(vec![String::from("b.md")]));
    drop(daemon);

    // The next start finds its head and clears nothing.
    let mut daemon = open(&db);
    daemon.know_marks().await.unwrap();
    daemon.tick().await.unwrap();
    assert_eq!(paths(&mut daemon).await, Ok(vec![String::from("b.md")]));
}

#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn one_wake_tells_of_the_lost_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    save(&mut open(&db), "w-1", "a.md").await;
    std::fs::remove_dir_all(crate::tools::workspace_for(&db)).unwrap();
    // The first start stops before any drive, so the second one finds the
    // same loss.
    for _ in 0..2 {
        let mut daemon = open(&db);
        daemon.know_marks().await.unwrap();
        let wakes = daemon.kit.stores.as_ref().unwrap().pending_wakes().unwrap();
        assert_eq!(wakes.len(), 1);
        assert!(wakes[0].about.contains("1 file"), "{}", wakes[0].about);
    }
}

/// A newer snapshot is the work of an op that has not committed yet, so
/// the start keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_never_clears_a_newer_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    save(&mut open(&db), "w-1", "a.md").await;
    let old = snapshot(&db);
    let digest = old.file_name().unwrap().to_str().unwrap()[17..].to_owned();
    let newer = old.with_file_name(format!("{:016x}-{digest}", i64::MAX));
    std::fs::rename(&old, &newer).unwrap();

    let mut daemon = open(&db);
    assert_eq!(
        paths(&mut daemon).await,
        Ok(vec![String::from("a.md")]),
        "the page shows the files that the op saved"
    );
    daemon.know_marks().await.unwrap();
    daemon.tick().await.unwrap();
    assert!(newer.exists());
}

/// An older snapshot is the best copy that is left. The reset deletes it,
/// so a copy goes beside the workspace first.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_snapshot_is_kept_beside_the_cleared_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let first = {
        let mut daemon = open(&db);
        save(&mut daemon, "w-1", "a.md").await;
        let first = snapshot(&db);
        let bytes = std::fs::read(&first).unwrap();
        save(&mut daemon, "w-2", "b.md").await;
        std::fs::remove_file(snapshot(&db)).unwrap();
        std::fs::write(&first, bytes).unwrap();
        first
    };

    let mut daemon = open(&db);
    daemon.know_marks().await.unwrap();
    daemon.tick().await.unwrap();
    assert_eq!(paths(&mut daemon).await, Ok(Vec::new()));
    assert!(!first.exists(), "the reset cleared the workspace");
    let kept = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("workspace.before-"))
        .unwrap();
    let scope = first.parent().unwrap().file_name().unwrap();
    assert!(kept.join(scope).join(first.file_name().unwrap()).exists());
}

/// With the file tools off, the start leaves the workspace as it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_without_file_tools_clears_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    save(&mut open(&db), "w-1", "a.md").await;
    let folder = crate::tools::workspace_for(&db);
    let away = dir.path().join("away");
    std::fs::rename(&folder, &away).unwrap();
    let mut off = config();
    off.tools.files = false;
    {
        let model = Arc::new(MemoryModel::default());
        let mut daemon = Daemon::open(&db, &off, model, UID, false).unwrap();
        daemon.know_marks().await.unwrap();
        daemon.tick().await.unwrap();
    }
    std::fs::rename(&away, &folder).unwrap();
    assert_eq!(
        paths(&mut open(&db)).await,
        Ok(vec![String::from("a.md")]),
        "the files come back with the folder"
    );
}
