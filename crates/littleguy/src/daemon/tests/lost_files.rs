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
    let mut backups = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("workspace.before-"));
    let kept = backups.next().unwrap();
    assert!(backups.next().is_none(), "recovery needs just one backup");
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

/// Puts the files of `db` where an `lg` from before issue #678 kept them:
/// in the one folder of each database there.
fn share(db: &Path) {
    let shared = db.with_file_name(crate::tools::WORKSPACE_DIR);
    std::fs::rename(crate::tools::workspace_for(db), shared).unwrap();
}

/// Starts the assistant of `db`, as `lg` does before its first drive.
async fn started(db: &Path) -> Daemon {
    let mut daemon = open(db);
    daemon.know_marks().await.unwrap();
    daemon.tick().await.unwrap();
    daemon
}

#[tokio::test(flavor = "multi_thread")]
async fn two_databases_in_one_folder_keep_their_own_files() {
    let dir = tempfile::tempdir().unwrap();
    let [first, second, home] = ["one.db", "two.db", "lg.db"].map(|name| dir.path().join(name));
    save(&mut open(&first), "w-1", "a.md").await;
    save(&mut open(&second), "w-2", "b.md").await;
    save(&mut open(&home), "w-3", "c.md").await;
    for (db, path) in [(&first, "a.md"), (&second, "b.md"), (&home, "c.md")] {
        assert_eq!(
            paths(&mut started(db).await).await,
            Ok(vec![String::from(path)])
        );
    }
}

/// An install from before issue #678 keeps its files, whatever the name of
/// its database is.
#[tokio::test(flavor = "multi_thread")]
async fn the_files_of_a_shared_folder_come_to_the_folder_of_their_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("one.db");
    save(&mut open(&db), "w-1", "a.md").await;
    share(&db);

    // A new database beside it takes no file of it.
    let other = dir.path().join("two.db");
    assert_eq!(paths(&mut started(&other).await).await, Ok(Vec::new()));

    let mut daemon = started(&db).await;
    assert_eq!(paths(&mut daemon).await, Ok(vec![String::from("a.md")]));
    save(&mut daemon, "w-2", "b.md").await;
    drop(daemon);
    assert_eq!(
        paths(&mut started(&db).await).await,
        Ok(vec![String::from("a.md"), String::from("b.md")])
    );
}

/// The same task on two databases saves the same bytes. The snapshot that
/// is left then serves both.
#[tokio::test(flavor = "multi_thread")]
async fn equal_files_of_two_databases_come_to_both() {
    let dir = tempfile::tempdir().unwrap();
    let [first, second] = ["one.db", "two.db"].map(|name| dir.path().join(name));
    save(&mut open(&first), "w-1", "a.md").await;
    save(&mut open(&second), "w-1", "a.md").await;
    std::fs::remove_dir_all(crate::tools::workspace_for(&first)).unwrap();
    share(&second);
    for db in [&first, &second] {
        assert_eq!(
            paths(&mut started(db).await).await,
            Ok(vec![String::from("a.md")])
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_database_keeps_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let [old, new] = ["lg.db", "home.db"].map(|name| dir.path().join(name));
    save(&mut open(&old), "w-1", "a.md").await;
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if let Some(rest) = name.strip_prefix("lg.db") {
            let to = dir.path().join(format!("home.db{rest}"));
            std::fs::rename(dir.path().join(&name), to).unwrap();
        }
    }
    assert!(new.exists());
    assert_eq!(
        paths(&mut started(&new).await).await,
        Ok(vec![String::from("a.md")])
    );
}

/// Before issue #678, the last database that wrote left the only snapshot.
/// The other one lost its files. It works again, and it neither shows the
/// files of the first nor deletes them.
#[tokio::test(flavor = "multi_thread")]
async fn the_database_that_lost_its_files_works_again_and_spares_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let [home, other] = ["lg.db", "two.db"].map(|name| dir.path().join(name));
    save(&mut open(&home), "w-1", "a.md").await;
    save(&mut open(&other), "w-2", "b.md").await;
    std::fs::remove_dir_all(crate::tools::workspace_for(&home)).unwrap();
    share(&other);

    let mut daemon = started(&home).await;
    assert_eq!(paths(&mut daemon).await, Ok(Vec::new()));
    save(&mut daemon, "w-3", "c.md").await;
    assert_eq!(paths(&mut daemon).await, Ok(vec![String::from("c.md")]));
    drop(daemon);
    assert_eq!(
        paths(&mut started(&other).await).await,
        Ok(vec![String::from("b.md")])
    );
}

/// The first write of `lg.db` deletes each older snapshot of `workspace/`.
/// One there can be the only copy of the files of another database.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_write_of_lg_db_spares_the_files_of_another_database() {
    let dir = tempfile::tempdir().unwrap();
    let [home, other] = ["lg.db", "two.db"].map(|name| dir.path().join(name));
    save(&mut open(&other), "w-1", "b.md").await;
    share(&other);

    let mut daemon = started(&home).await;
    save(&mut daemon, "w-2", "c.md").await;
    assert_eq!(paths(&mut daemon).await, Ok(vec![String::from("c.md")]));
    drop(daemon);
    assert_eq!(
        paths(&mut started(&other).await).await,
        Ok(vec![String::from("b.md")])
    );
}

/// A folder that does not read can hold the files. So a failed look clears
/// nothing, and a later start finds them.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_look_for_the_files_clears_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("one.db");
    save(&mut open(&db), "w-1", "a.md").await;
    let scope = snapshot(&db)
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_owned();
    share(&db);
    // Its name sorts before `workspace`. A file in place of the scope folder
    // fails the listing.
    let broken = dir.path().join("a.db.workspace");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(&scope), "in the way").unwrap();
    drop(started(&db).await);

    std::fs::remove_dir_all(&broken).unwrap();
    assert_eq!(
        paths(&mut started(&db).await).await,
        Ok(vec![String::from("a.md")])
    );
}

/// A look that fails still spares the files of another database.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_look_spares_the_files_of_another_database() {
    let dir = tempfile::tempdir().unwrap();
    let [home, other] = ["lg.db", "two.db"].map(|name| dir.path().join(name));
    save(&mut open(&other), "w-1", "b.md").await;
    let scope = snapshot(&other)
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_owned();
    share(&other);
    let broken = dir.path().join("a.db.workspace");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(&scope), "in the way").unwrap();

    save(&mut started(&home).await, "w-2", "c.md").await;
    std::fs::remove_dir_all(&broken).unwrap();
    assert_eq!(
        paths(&mut started(&other).await).await,
        Ok(vec![String::from("b.md")])
    );
}

/// With no copy of the files of another database, a write would delete
/// them. So it fails, and the rest of the assistant works.
#[tokio::test(flavor = "multi_thread")]
async fn no_write_runs_before_the_files_of_another_database_have_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let [home, other] = ["lg.db", "two.db"].map(|name| dir.path().join(name));
    save(&mut open(&other), "w-1", "b.md").await;
    share(&other);
    let kept = snapshot(&home);
    let name = kept.file_name().unwrap().to_str().unwrap();
    let generation = u64::from_str_radix(&name[..16], 16).unwrap();
    let shared = crate::tools::workspace_for(&home);
    let in_the_way = crate::tools::workspace_aside(&shared, generation);
    std::fs::write(&in_the_way, "in the way").unwrap();

    let mut daemon = started(&home).await;
    daemon
        .handle_request(UID, request("w-2", "save c.md tea"))
        .await;
    assert_eq!(snapshot(&home), kept, "the write saved and deleted nothing");
    let said = daemon.handle_request(UID, request("w-3", "hello")).await;
    assert!(matches!(said, Response::Reply { .. }));
    drop(daemon);

    std::fs::remove_file(&in_the_way).unwrap();
    save(&mut started(&home).await, "w-4", "c.md").await;
    assert_eq!(
        paths(&mut started(&other).await).await,
        Ok(vec![String::from("b.md")])
    );
}

/// Overlapping first writes before the upgrade left both snapshots in
/// `workspace/`. Start `lg.db` first, before the other can claim its files.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_with_a_head_spares_the_other_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let [home, other] = ["lg.db", "one.db"].map(|name| dir.path().join(name));
    save(&mut open(&home), "w-1", "a.md").await;
    save(&mut open(&other), "w-2", "b.md").await;
    let foreign = snapshot(&other);
    let head = snapshot(&home);
    let shared = head.with_file_name(foreign.file_name().unwrap());
    std::fs::rename(&foreign, &shared).unwrap();
    let name = head.file_name().unwrap().to_str().unwrap();
    let generation = u64::from_str_radix(&name[..16], 16).unwrap();
    let blocked = crate::tools::workspace_aside(&crate::tools::workspace_for(&home), generation);
    std::fs::write(&blocked, "in the way").unwrap();
    started(&home)
        .await
        .handle_request(UID, request("w-3", "save blocked.md tea"))
        .await;
    assert!(head.is_file() && shared.is_file());
    std::fs::remove_file(blocked).unwrap();

    save(&mut started(&home).await, "w-4", "c.md").await;
    assert_eq!(
        paths(&mut started(&home).await).await,
        Ok(vec![String::from("a.md"), String::from("c.md")])
    );
    assert!(!shared.exists());
    assert_eq!(
        paths(&mut started(&other).await).await,
        Ok(vec![String::from("b.md")])
    );
}
