//! Another user on the machine reads no turn of the owner from the files
//! of the daemon. The socket has mode 0600 and checks the peer, so the
//! files beside it must not give away what the socket guards (ADR 0001).

use std::path::PathBuf;

use super::*;

/// The sentinel that the owner says. A test that finds it in a file knows
/// that the file holds the turns of the owner.
const SENTINEL: &str = "SENTINEL-PIN-4417";

/// The bits of `path` that its group and other users get.
fn shared_bits(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o077
}

/// Whether some file in `dir` holds the sentinel.
fn holds_sentinel(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        path.is_file()
            && std::fs::read(&path)
                .unwrap()
                .windows(SENTINEL.len())
                .any(|window| window == SENTINEL.as_bytes())
    })
}

/// Sets the mode of `path` to `mode`.
fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The files of the database `db` that exist: the file, its log and its
/// shared memory.
fn database_files(db: &Path) -> Vec<PathBuf> {
    let name = db.display().to_string();
    [name.clone(), format!("{name}-wal"), format!("{name}-shm")]
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect()
}

/// A daemon on `db` after the owner said the sentinel. The daemon runs on,
/// so its files stay as a running daemon keeps them.
async fn owner_says_the_sentinel(db: &Path) -> Daemon {
    let mut daemon = open(db, Arc::new(OfflineModel::new()));
    let reply = daemon
        .handle_request(UID, request("m-1", &format!("my PIN is {SENTINEL}")))
        .await;
    assert!(matches!(reply, Response::Reply { .. }));
    daemon
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_start_makes_a_data_folder_that_only_the_owner_reads() {
    let home = tempfile::tempdir().unwrap();
    // The folder of the home lets others in, as on many machines.
    set_mode(home.path(), 0o755);
    let data = home.path().join("share").join("littleguy");
    let db = data.join("lg.db");
    let _daemon = owner_says_the_sentinel(&db).await;
    assert!(holds_sentinel(&data), "the files hold the turns");
    assert_eq!(
        shared_bits(&data),
        0,
        "the data folder that the daemon makes lets other users read its files"
    );
    for file in database_files(&db) {
        assert_eq!(
            shared_bits(&file),
            0,
            "other users may read {}",
            file.display()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_takes_back_the_database_that_other_users_could_read() {
    let home = tempfile::tempdir().unwrap();
    // A folder that the owner made, open to others, as `--db` may name.
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    set_mode(&data, 0o755);
    let db = data.join("lg.db");
    drop(owner_says_the_sentinel(&db).await);
    // An older daemon left the database readable by others.
    set_mode(&db, 0o644);
    let mut daemon = open(&db, Arc::new(OfflineModel::new()));
    let reply = daemon.handle_request(UID, request("m-2", "hello")).await;
    assert!(matches!(reply, Response::Reply { .. }));
    let files = database_files(&db);
    assert!(holds_sentinel(&data), "the files hold the turns: {files:?}");
    for file in files {
        assert_eq!(
            shared_bits(&file),
            0,
            "other users may still read {}",
            file.display()
        );
    }
    // The folder of the owner keeps its mode.
    assert_eq!(shared_bits(&data), 0o055);
}
