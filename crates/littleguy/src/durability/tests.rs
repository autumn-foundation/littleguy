use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
use littleguy_core::S3Replica;
use littleguy_stores::SqliteStores;
use serde_json::json;

use autumn_web::db::fleet_ownership::{Grant, OwnershipError, OwnershipRow, OwnershipTable};
use autumn_web::lock::FencingToken;

use super::*;

fn owner(name: &str) -> OwnerName {
    OwnerName::new(String::from(name)).unwrap()
}

pub(super) fn mark() -> OwnerName {
    owner("mark")
}

pub(super) fn config(volume: &Path, replica: &Path, restore_missing: bool) -> DurabilityConfig {
    DurabilityConfig {
        root: Some(volume.join("fleet")),
        restore_missing,
        rpo_secs: 2,
        replica: Replica::Path(replica.to_path_buf()),
        prefix: String::from("littleguy"),
        ownership: None,
    }
}

fn scope(owner: &OwnerName) -> MemoryScope {
    MemoryScope::new(format!("agent:assistant/{owner}"))
}

pub(super) async fn entries(stores: &SqliteStores, owner: &OwnerName) -> Vec<String> {
    let blocks = MemoryStore::load(stores, &scope(owner)).await.unwrap();
    blocks
        .into_iter()
        .find(|block| block.label == "memory")
        .unwrap()
        .entries
}

/// Writes one row of each store in the tenant database at `path`.
pub(super) async fn remember(path: &Path, owner: &OwnerName, fact: &str) {
    let stores = SqliteStores::open_shared(path).unwrap();
    let add = MemoryOp::Add {
        block: String::from("memory"),
        text: fact.to_owned(),
    };
    stores
        .apply(&scope(owner), add, &EditKey::new("k1"))
        .await
        .unwrap();
    stores.mark_sent("brief:1").unwrap();
    stores
        .record_notice(&littleguy_stores::Notice {
            key: "k",
            execution: "e1",
            signal: "tool_approval:0:0:c",
            tool: "run_code",
            arguments: &json!({"a": 1}),
            truncated: false,
            reason: "ask",
        })
        .unwrap();
}

/// `path` as the fleet spells it: the real path of its folder, then its
/// name. On Windows a real path starts with `\\?\`.
pub(super) fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path.parent().unwrap())
        .unwrap()
        .join(path.file_name().unwrap())
}

/// The files under `dir`, as paths relative to it, sorted.
pub(super) fn files_under(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let Ok(relative) = path.strip_prefix(base) {
                // A replica key has slashes on each system.
                out.push(relative.display().to_string().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tenant_lives_in_the_root_and_ships_under_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let durable = Durability::open(
        &config(&volume, &replica, false),
        &volume.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let root = real(&volume.join("fleet"));
    assert_eq!(durable.root(), root);
    let tenant = durable.tenant().unwrap();
    assert_eq!(tenant.path(), root.join("mark.db"));
    assert_eq!(tenant.runtime(), root.join("mark.harvest.db"));
    assert_eq!(tenant.owner, mark());
    // The host takes the home before the tenant opens, at the same path.
    let before = runtime_path(
        &config(&volume, &replica, false),
        &volume.join("lg.db"),
        &mark(),
    )
    .unwrap();
    assert_eq!(real(&before), tenant.runtime());
    remember(tenant.path(), &mark(), "Mark drinks tea").await;
    let path = tenant.path().to_path_buf();
    durable.close().await;
    let stores = SqliteStores::open_shared(&path).unwrap();
    assert_eq!(
        entries(&stores, &mark()).await,
        vec![String::from("Mark drinks tea")]
    );
    let shipped = files_under(&replica);
    assert!(
        shipped
            .iter()
            .any(|file| file.starts_with("littleguy/tenants/mark/")),
        "no replica under littleguy/tenants/mark/: {shipped:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_agents_of_one_owner_share_a_bucket_under_two_prefixes() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let under = |volume: &Path, prefix: &str| DurabilityConfig {
        prefix: String::from(prefix),
        ..config(volume, &replica, true)
    };
    for (name, fact) in [
        ("scout", "Scout reads the news"),
        ("coder", "Coder writes Rust"),
    ] {
        let volume = dir.path().join(name);
        let durable = Durability::open(
            &under(&volume, &format!("agents/{name}")),
            &volume.join("lg.db"),
            &mark(),
            None,
        )
        .await
        .unwrap();
        remember(durable.tenant().unwrap().path(), &mark(), fact).await;
        write_runtime(durable.tenant().unwrap().runtime(), name);
        durable.ship_runtime().unwrap();
        durable.close().await;
    }
    let shipped = files_under(&replica);
    for name in ["scout", "coder"] {
        for key in [
            format!("agents/{name}/tenants/mark/"),
            format!("agents/{name}/tenants/mark/harvest/"),
        ] {
            assert!(
                shipped.iter().any(|file| file.starts_with(&key)),
                "no replica under {key}: {shipped:?}"
            );
        }
    }
    assert!(
        !shipped.iter().any(|file| file.starts_with("littleguy/")),
        "a key left its prefix: {shipped:?}"
    );
    // Each agent comes back with its own rows on a new volume.
    let volume = dir.path().join("scout-2");
    let durable = Durability::open(
        &under(&volume, "agents/scout"),
        &volume.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let stores = SqliteStores::open_shared(durable.tenant().unwrap().path()).unwrap();
    assert_eq!(
        entries(&stores, &mark()).await,
        vec![String::from("Scout reads the news")]
    );
    drop(stores);
    durable.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_comes_back_from_the_replica_on_a_new_volume() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let first = dir.path().join("volume-a");
    let durable = Durability::open(
        &config(&first, &replica, true),
        &first.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    remember(durable.tenant().unwrap().path(), &mark(), "Mark drinks tea").await;
    durable.close().await;

    // The volume is lost. A new one has no tenant file at all.
    let second = dir.path().join("volume-b");
    let durable = Durability::open(
        &config(&second, &replica, true),
        &second.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let tenant = durable.tenant().unwrap();
    assert!(tenant.path().starts_with(real(&second.join("fleet"))));
    let stores = SqliteStores::open_shared(tenant.path()).unwrap();
    assert_eq!(
        entries(&stores, &mark()).await,
        vec![String::from("Mark drinks tea")]
    );
    assert!(stores.was_sent("brief:1").unwrap());
    assert_eq!(stores.approval(1).unwrap().unwrap().tool, "run_code");
    drop(stores);
    durable.close().await;
}

/// Makes the F1 layout of `owner` on `volume`: the tenant file with rows,
/// shipped by the single-file replicator of F1 to `replica`.
async fn f1_volume(volume: &Path, replica: &Path, owner: &OwnerName) -> PathBuf {
    let path = volume.join("fleet").join(format!("{owner}.db"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    SqliteStores::create_shared(&path).unwrap();
    let settings = ReplicationConfig {
        enabled: true,
        rpo_secs: 2,
        prefix: Some(String::from("littleguy/tenants/")),
        path: Some(replica.display().to_string()),
        ..ReplicationConfig::default()
    };
    let url = format!("sqlite://{}", path.display());
    let name = owner.as_str().to_owned();
    let mut replicator = tokio::task::spawn_blocking(move || {
        let clock: Arc<dyn ClockSource> = Arc::new(SystemClock);
        autumn_web::replication::build(&settings, &url, &name, None, clock)
            .unwrap()
            .replicator
    })
    .await
    .unwrap();
    replicator = tokio::task::spawn_blocking(move || {
        replicator.tick().unwrap();
        replicator
    })
    .await
    .unwrap();
    remember(&path, owner, "Mark drinks tea").await;
    tokio::task::spawn_blocking(move || {
        replicator.tick().unwrap();
        drop(replicator);
    })
    .await
    .unwrap();
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn an_f1_tenant_file_opens_without_a_migration_step() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let path = f1_volume(&volume, &replica, &mark()).await;
    let fleet = Durability::open(
        &config(&volume, &replica, false),
        &volume.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    // The same file opens, with its rows, and nothing else ran first.
    assert_eq!(fleet.tenant().unwrap().path(), real(&path));
    let stores = SqliteStores::open_shared(&path).unwrap();
    assert_eq!(
        entries(&stores, &mark()).await,
        vec![String::from("Mark drinks tea")]
    );
    assert!(stores.was_sent("brief:1").unwrap());
    drop(stores);
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_f1_replica_restores_on_a_new_volume() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    f1_volume(&dir.path().join("volume-a"), &replica, &mark()).await;

    let second = dir.path().join("volume-b");
    let fleet = Durability::open(
        &config(&second, &replica, true),
        &second.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let stores = SqliteStores::open_shared(fleet.tenant().unwrap().path()).unwrap();
    assert_eq!(
        entries(&stores, &mark()).await,
        vec![String::from("Mark drinks tea")]
    );
    drop(stores);
    fleet.close().await;
    // The fleet ships on, under the same F1 key.
    let shipped = files_under(&replica);
    assert!(
        shipped
            .iter()
            .all(|file| file.starts_with("littleguy/tenants/mark/")),
        "{shipped:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopen_on_the_same_volume_keeps_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    // The default root is `fleet` beside the database.
    let fleet = DurabilityConfig {
        root: None,
        ..config(&volume, &replica, false)
    };
    let db = volume.join("lg.db");
    let opened = Durability::open(&fleet, &db, &mark(), None).await.unwrap();
    let path = opened.tenant().unwrap().path().to_path_buf();
    assert!(path.starts_with(real(&volume.join(ROOT_DIR))));
    remember(&path, &mark(), "Mark drinks tea").await;
    opened.close().await;

    let opened = Durability::open(&fleet, &db, &mark(), None).await.unwrap();
    let stores = SqliteStores::open_shared(&path).unwrap();
    assert!(stores.was_sent("brief:1").unwrap());
    drop(stores);
    opened.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_restore_a_new_volume_starts_empty() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let first = dir.path().join("volume-a");
    let fleet = Durability::open(
        &config(&first, &replica, false),
        &first.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    remember(fleet.tenant().unwrap().path(), &mark(), "tea").await;
    fleet.close().await;

    let second = dir.path().join("volume-b");
    let fleet = Durability::open(
        &config(&second, &replica, false),
        &second.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let stores = SqliteStores::open_shared(fleet.tenant().unwrap().path()).unwrap();
    assert!(!stores.was_sent("brief:1").unwrap());
    drop(stores);
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replica_without_its_keys_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = DurabilityConfig {
        root: Some(dir.path().join("fleet")),
        restore_missing: false,
        rpo_secs: 30,
        replica: Replica::S3(S3Replica {
            bucket: String::from("lg"),
            region: Some(String::from("auto")),
            endpoint: Some(String::from("https://replica.invalid")),
            access_key_id_env: String::from("LG_TEST_UNSET_REPLICA_KEY_ID"),
            secret_access_key_env: String::from("LG_TEST_UNSET_REPLICA_SECRET"),
            force_path_style: true,
        }),
        prefix: String::from("littleguy"),
        ownership: None,
    };
    let error = Durability::open(&fleet, &dir.path().join("lg.db"), &mark(), None)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("LG_TEST_UNSET_REPLICA_KEY_ID"),
        "the error names no variable"
    );
}

#[test]
fn the_replica_settings_follow_the_config() {
    let dir = Path::new("/data");
    let fleet = config(dir, Path::new("/replica"), false);
    let path = replication_config(&fleet);
    assert!(path.enabled);
    assert_eq!(path.rpo_secs, 2);
    assert_eq!(path.path.as_deref(), Some("/replica"));
    assert!(path.s3.is_none());
    let settings = replication_settings(&fleet, Path::new("/data/fleet"));
    assert_eq!(settings.root, "littleguy");
    assert_eq!(settings.sync_interval, Duration::from_secs(1));
    // The runtime file reaches gigabytes, so its base snapshot is daily.
    let runtime = runtime_settings(&settings);
    assert_eq!(runtime.snapshot_interval, Duration::from_hours(24));
    assert_eq!(runtime.sync_interval, settings.sync_interval);
    assert!(runtime.verify_interval.is_none());
    // Each checkpoint can cost a copy of the whole file, so they are rarer.
    assert_eq!(runtime.max_wal_bytes, 64 << 20);
    assert_eq!(settings.max_wal_bytes, 16 << 20);
    let tenant = fleet_config(Path::new("/data/fleet")).unwrap();
    assert_eq!(tenant.path.as_deref(), Some(TENANT_PATH));
    assert_eq!(tenant.idle_close_secs, 0);
    assert_eq!(tenant.create_on_demand, Some(true));
    assert_eq!(
        runtime_of(Path::new("/f/mark.db")),
        Path::new("/f/mark.harvest.db")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_that_is_no_tenant_name_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = config(dir.path(), &dir.path().join("replica"), false);
    let error = Durability::open(&fleet, &dir.path().join("lg.db"), &owner("Mark"), None)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("tenant name"),
        "a plain error"
    );
}

/// Writes one row in a table of its own into the runtime at `path`.
fn mark_runtime(path: &Path) {
    drop(autumn_harvest_sqlite::SqliteRuntime::open(path).unwrap());
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS lg_test (v TEXT); INSERT INTO lg_test VALUES ('kept');",
    )
    .unwrap();
}

fn runtime_row(path: &Path) -> String {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.query_row("SELECT v FROM lg_test", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn the_runtime_moves_into_the_root_once_with_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("lg.db");
    let new = dir.path().join("fleet").join("mark.harvest.db");
    // Nothing to move: the home lock alone.
    drop(take_home(&old, &new).unwrap());
    assert!(!crate::daemon::moved_marker(&old).exists());
    mark_runtime(&old);
    let home = take_home(&old, &new).unwrap();
    assert!(!old.exists());
    assert_eq!(runtime_row(&new), "kept");
    let marker = std::fs::read_to_string(crate::daemon::moved_marker(&old)).unwrap();
    assert_eq!(marker, new.display().to_string());
    // While the home is held, no daemon opens a runtime in `lg.db`.
    assert!(autumn_harvest_sqlite::SqliteRuntime::open(&old).is_err());
    assert!(take_home(&old, &new).is_err(), "two holders of one home");
    drop(home);
    // A second start finds the runtime in the fleet. An old file beside it
    // stays where it is.
    mark_runtime(&old);
    drop(take_home(&old, &new).unwrap());
    assert!(old.exists());
}

#[test]
fn a_running_daemon_stops_the_move() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("lg.db");
    let new = dir.path().join("fleet").join("mark.harvest.db");
    let held = autumn_harvest_sqlite::SqliteRuntime::open(&old).unwrap();
    let error = take_home(&old, &new).unwrap_err();
    assert!(format!("{error:#}").contains("lg.db"), "{error:#}");
    assert!(old.exists());
    assert!(!new.exists());
    drop(held);
}

#[test]
fn a_stale_wal_beside_the_new_runtime_stops_the_move() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("lg.db");
    let new = dir.path().join("fleet").join("mark.harvest.db");
    mark_runtime(&old);
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::write(with_suffix(&new, "-wal"), b"stale").unwrap();
    let error = take_home(&old, &new).unwrap_err().to_string();
    assert!(error.contains("left from an earlier runtime"), "{error}");
    assert!(old.exists(), "the runtime stays where it was");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_in_the_home_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = DurabilityConfig {
        root: Some(dir.path().to_path_buf()),
        ..config(dir.path(), &dir.path().join("replica"), false)
    };
    let error = Durability::open(&fleet, &dir.path().join("lg.db"), &owner("lg"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("its own folder"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tenant_that_does_not_open_closes_the_replication() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = config(dir.path(), &dir.path().join("replica"), false);
    // A folder where the file of `mark` goes cannot open as a database.
    let blocker = dir.path().join("fleet").join("mark.db");
    std::fs::create_dir_all(blocker.join("x")).unwrap();
    let db = dir.path().join("lg.db");
    assert!(Durability::open(&fleet, &db, &mark(), None).await.is_err());
    // The failed open let go of the folder, so it opens once the way is clear.
    std::fs::remove_dir_all(&blocker).unwrap();
    let opened = Durability::open(&fleet, &db, &mark(), None).await.unwrap();
    opened.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_replica_fails_the_restore() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    f1_volume(&dir.path().join("volume-a"), &replica, &mark()).await;
    // Each generation file of the replica loses its bytes.
    let root = replica.join("littleguy/tenants/mark");
    for file in files_under(&root) {
        std::fs::write(root.join(file), b"broken").unwrap();
    }
    let second = dir.path().join("volume-b");
    let error = Durability::open(
        &config(&second, &replica, true),
        &second.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("failed"), "{error:#}");
}

pub(super) fn keys_in(dir: &Path) -> (Arc<dyn ReplicaDestination>, F1Keys) {
    let raw: Arc<dyn ReplicaDestination> =
        Arc::new(autumn_web::replication::FileDestination::new(dir.display().to_string()).unwrap());
    (Arc::clone(&raw), F1Keys::new(raw, "littleguy"))
}

#[test]
fn a_tenant_key_of_the_engine_lands_on_the_f1_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, keys) = keys_in(dir.path());
    keys.put("littleguy/fleet/tenant/mark/generations/a", b"one")
        .unwrap();
    keys.put("littleguy/fleet/slot/00001/x", b"two").unwrap();
    // The tenant key is the F1 key. Any other key stays as it is.
    assert_eq!(
        raw.get("littleguy/tenants/mark/generations/a").unwrap(),
        b"one"
    );
    assert_eq!(raw.get("littleguy/fleet/slot/00001/x").unwrap(), b"two");
    assert_eq!(
        keys.get("littleguy/fleet/tenant/mark/generations/a")
            .unwrap(),
        b"one"
    );
    // A list gives the keys of the fleet back.
    assert_eq!(
        keys.list("littleguy/fleet/tenant/mark/").unwrap(),
        ["littleguy/fleet/tenant/mark/generations/a"]
    );
    assert_eq!(
        keys.list("littleguy/fleet/").unwrap(),
        [
            "littleguy/fleet/slot/00001/x",
            "littleguy/fleet/tenant/mark/generations/a"
        ]
    );
    assert_eq!(keys.list("littleguy/").unwrap().len(), 2);
    assert_eq!(
        keys.list("littleguy/fleet/tenant/ana/").unwrap(),
        Vec::<String>::new()
    );
    // A file round trip and a delete use the F1 key too.
    let file = dir.path().join("body");
    std::fs::write(&file, b"three").unwrap();
    keys.put_file("littleguy/fleet/tenant/ana/b", &file)
        .unwrap();
    assert_eq!(raw.get("littleguy/tenants/ana/b").unwrap(), b"three");
    let back = dir.path().join("back");
    keys.get_to_file("littleguy/fleet/tenant/ana/b", &back)
        .unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), b"three");
    keys.delete("littleguy/fleet/tenant/ana/b").unwrap();
    assert!(raw.get("littleguy/tenants/ana/b").is_err());
    assert_eq!(keys.describe(), raw.describe());
}

#[test]
fn a_prefix_without_its_slash_does_not_match_a_longer_owner() {
    let dir = tempfile::tempdir().unwrap();
    let (_, keys) = keys_in(dir.path());
    keys.put("littleguy/fleet/tenant/ana/a", b"1").unwrap();
    keys.put("littleguy/fleet/tenant/anabel/a", b"2").unwrap();
    assert_eq!(
        keys.list("littleguy/fleet/tenant/ana/").unwrap(),
        ["littleguy/fleet/tenant/ana/a"]
    );
    assert_eq!(keys.list("littleguy/fleet/tenant/ana").unwrap().len(), 2);
    assert_eq!(keys.list("littleguy/fleet/tenant").unwrap().len(), 2);
}

#[test]
fn a_moved_runtime_without_its_marker_gets_one() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("lg.db");
    let new = dir.path().join("fleet").join("mark.harvest.db");
    // A crash after the rename, before the marker.
    mark_runtime(&old);
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::rename(&old, &new).unwrap();
    drop(take_home(&old, &new).unwrap());
    assert!(crate::daemon::moved_marker(&old).exists());
}

#[cfg(unix)]
#[test]
fn a_symlinked_runtime_does_not_move() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.db");
    mark_runtime(&target);
    let old = dir.path().join("lg.db");
    std::os::unix::fs::symlink(&target, &old).unwrap();
    let new = dir.path().join("fleet").join("mark.harvest.db");
    let error = take_home(&old, &new).unwrap_err().to_string();
    assert!(error.contains("symbolic link"), "{error}");
    assert!(old.exists() && !new.exists());
}

#[test]
fn a_bare_database_name_locks_the_working_folder() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = std::env::current_dir().unwrap();
    // The lock path of a bare name is the same as of its full path.
    let bare = lock_path(Path::new("lg.db")).unwrap();
    assert_eq!(bare, cwd.canonicalize().unwrap().join("lg.db.lock"));
    let full = lock_path(&dir.path().join("lg.db")).unwrap();
    assert_eq!(full, dir.path().canonicalize().unwrap().join("lg.db.lock"));
}

#[cfg(feature = "refine")]
#[tokio::test(flavor = "multi_thread")]
async fn the_overlays_and_the_pointer_come_back_from_the_replica() {
    use crate::refine::tests::opened;
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let first = dir.path().join("volume-a");
    let db = first.join("lg.db");
    // The home of mark holds an overlays.db from before durability.
    std::fs::create_dir_all(&first).unwrap();
    let local = opened(&db, None).unwrap();
    local.put("{}", "mark").await.unwrap();
    local.activate(1, None, "mark").await.unwrap();
    drop(local);

    let fleet = Durability::open(&config(&first, &replica, true), &db, &mark(), None)
        .await
        .unwrap();
    let refine = opened(&db, Some(fleet.tenant().unwrap().path())).unwrap();
    refine
        .put(r#"{"guardrails": "Be short."}"#, "mark")
        .await
        .unwrap();
    refine.activate(2, None, "mark").await.unwrap();
    drop(refine);
    fleet.close().await;

    // The volume is lost. A new one has no tenant and no overlays.db.
    let second = dir.path().join("volume-b");
    let db = second.join("lg.db");
    let fleet = Durability::open(&config(&second, &replica, true), &db, &mark(), None)
        .await
        .unwrap();
    let refine = opened(&db, Some(fleet.tenant().unwrap().path())).unwrap();
    let (pointer, entries) = refine.list().await.unwrap();
    assert_eq!(pointer.active, Some(2), "the active pointer came back");
    assert_eq!(pointer.head, Some(2), "the moves came back");
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.version)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    // The move log came back too, so a rollback finds the version before.
    let back = refine.rollback("mark").await.unwrap();
    assert_eq!((back.from, back.to), (2, 1));
    drop(refine);
    fleet.close().await;
}

/// The ownership table of zerg, in memory, at the time of the system clock.
/// The flag takes zerg offline: each call fails as a dropped connection.
#[derive(Default)]
pub(super) struct Table(Mutex<OwnershipTable>, AtomicBool);

type Decided<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

impl Table {
    fn decide<T>(
        &self,
        decide: impl FnOnce(&mut OwnershipTable, i64) -> Result<T, OwnershipError>,
    ) -> Result<T, OwnershipError> {
        if self.1.load(Ordering::Acquire) {
            return Err(OwnershipError::Store(String::from(
                "outbound HTTP request failed: error sending request",
            )));
        }
        let now = SystemClock.now().as_millisecond();
        let mut table = self.0.lock().unwrap();
        let mut after = table.clone();
        let decided = decide(&mut after, now);
        if decided.is_ok() {
            *table = after;
        }
        decided
    }

    /// Ends every lease, and gives every slot to `host`: a move that
    /// skipped this host.
    pub(super) fn give_to(&self, host: &str) {
        let mut table = self.0.lock().unwrap();
        let rows = table
            .rows()
            .iter()
            .cloned()
            .map(|row| OwnershipRow {
                lease_expires_ms: 0,
                ..row
            })
            .collect();
        *table = OwnershipTable::from_parts(rows, table.last_epoch());
        let now = SystemClock.now().as_millisecond();
        table
            .claim(
                SlotRange::ALL,
                &OwnerId::new(host).unwrap(),
                now,
                Duration::from_secs(60),
            )
            .unwrap();
    }

    /// Takes zerg offline, or brings it back.
    pub(super) fn set_offline(&self, offline: bool) {
        self.1.store(offline, Ordering::Release);
    }

    fn live(&self) -> Vec<String> {
        let now = SystemClock.now().as_millisecond();
        self.0
            .lock()
            .unwrap()
            .rows()
            .iter()
            .filter(|row| row.lease_expires_ms > now)
            .map(|row| row.owner.to_string())
            .collect()
    }
}

impl SlotOwnershipStore for Table {
    fn claim<'a>(
        &'a self,
        range: SlotRange,
        owner: &'a OwnerId,
        ttl: Duration,
        floor: u64,
    ) -> Decided<'a, Result<Grant, OwnershipError>> {
        let decided = self.decide(|table, now| table.claim_above(range, owner, now, ttl, floor));
        Box::pin(std::future::ready(decided))
    }

    fn renew<'a>(
        &'a self,
        range: SlotRange,
        owner: &'a OwnerId,
        epoch: FencingToken,
        ttl: Duration,
    ) -> Decided<'a, Result<Grant, OwnershipError>> {
        let decided = self.decide(|table, now| table.renew(range, owner, epoch, now, ttl));
        Box::pin(std::future::ready(decided))
    }

    fn release<'a>(
        &'a self,
        range: SlotRange,
        owner: &'a OwnerId,
        epoch: FencingToken,
    ) -> Decided<'a, Result<bool, OwnershipError>> {
        let decided = self.decide(|table, now| Ok(table.release(range, owner, epoch, now)));
        Box::pin(std::future::ready(decided))
    }

    fn rows(&self) -> Decided<'_, Result<Vec<OwnershipRow>, OwnershipError>> {
        let decided = self.decide(|table, _| Ok(table.rows().to_vec()));
        Box::pin(std::future::ready(decided))
    }
}

/// A fleet on `volume` of the host `host`, with its slots in zerg.
fn owned(volume: &Path, replica: &Path, host: &str) -> DurabilityConfig {
    DurabilityConfig {
        ownership: Some(littleguy_core::DurabilityOwnership {
            url: String::from("http://127.0.0.1:1/fleet/ownership"),
            token_env: String::from("ZERG_FLEET_TOKEN"),
            host: host.to_owned(),
            lease_secs: 3,
        }),
        ..config(volume, replica, true)
    }
}

pub(super) async fn open_owned(
    volume: &Path,
    replica: &Path,
    host: &str,
    table: &Arc<Table>,
) -> Result<Durability> {
    let store: Arc<dyn SlotOwnershipStore> = Arc::clone(table) as Arc<dyn SlotOwnershipStore>;
    Durability::open_with(
        &owned(volume, replica, host),
        &volume.join("lg.db"),
        &mark(),
        Some(store),
    )
    .await
}

/// A wrong `url` and a zerg that is down fail the same way, so the error
/// names the address that gave no answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_zerg_that_does_not_answer_the_claim_is_named_with_its_setting() {
    let (volume, replica) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let table = Arc::new(Table::default());
    table.1.store(true, Ordering::Release);
    let error = open_owned(volume.path(), replica.path(), "lg-a", &table)
        .await
        .err()
        .unwrap()
        .to_string();
    for part in [
        "http://127.0.0.1:1/fleet/ownership",
        "[durability.ownership] url",
        "error sending request",
        "README.md",
    ] {
        assert!(error.contains(part), "{part}: {error}");
    }
}

/// Writes `value` as the one row of the test table of the open runtime at
/// `path`. The checkpoint stays off, as the daemon keeps it.
pub(super) fn write_runtime(path: &Path, value: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(
        "PRAGMA wal_autocheckpoint = 0; CREATE TABLE IF NOT EXISTS lg_test (v TEXT); DELETE FROM lg_test;",
    )
    .unwrap();
    conn.execute("INSERT INTO lg_test VALUES (?1)", [value])
        .unwrap();
}

/// Serves one host until its runtime ships: opens the fleet, writes
/// `value` in the runtime, ships it and closes.
async fn serve_once(
    volume: &Path,
    replica: &Path,
    host: &str,
    table: &Arc<Table>,
    value: &str,
) -> u64 {
    let fleet = open_owned(volume, replica, host, table).await.unwrap();
    let tenant = fleet.tenant().unwrap();
    let (epoch, runtime) = (tenant.epoch.unwrap(), tenant.runtime().to_path_buf());
    assert_eq!(
        autumn_harvest_sqlite::fleet_epoch::read(&runtime).unwrap(),
        epoch
    );
    let daemon = autumn_harvest_sqlite::SqliteRuntime::open_replicated(&runtime).unwrap();
    write_runtime(&runtime, value);
    let mut copied = fleet.ship_runtime().unwrap();
    // The first ship tells that the replica holds a copy of the file.
    tokio::time::timeout(Duration::from_secs(30), copied.wait_for(|done| *done))
        .await
        .unwrap()
        .unwrap();
    drop(daemon);
    fleet.close().await;
    epoch
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runtime_follows_its_tenant_from_host_to_host_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("volume-a"), dir.path().join("volume-b"));
    let table = Arc::new(Table::default());

    // Host A claims the slots, and B cannot open while A holds them.
    let fleet = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    assert_eq!(fleet.tenant().unwrap().epoch, Some(1));
    let error = open_owned(&b, &replica, "lg-b", &table).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("another host holds"),
        "{error:#}"
    );
    fleet.close().await;
    // A releases at close, so B gets the slots without a wait.
    assert!(table.live().is_empty(), "{:?}", table.live());
    assert_eq!(serve_once(&b, &replica, "lg-b", &table, "from b").await, 2);

    // A takes the tenant back. Its own runtime is older than the replica,
    // so the runtime of B replaces it.
    assert_eq!(serve_once(&a, &replica, "lg-a", &table, "from a").await, 3);
    let fleet = open_owned(&b, &replica, "lg-b", &table).await.unwrap();
    let tenant = fleet.tenant().unwrap();
    assert_eq!(tenant.epoch, Some(4));
    assert_eq!(runtime_row(tenant.runtime()), "from a");
    fleet.close().await;

    let fleet = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    let tenant = fleet.tenant().unwrap();
    assert_eq!(runtime_row(tenant.runtime()), "from a");
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_comes_back_to_a_stale_runtime_restores_it() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("volume-a"), dir.path().join("volume-b"));
    let table = Arc::new(Table::default());
    assert_eq!(serve_once(&a, &replica, "lg-a", &table, "old").await, 1);
    assert_eq!(serve_once(&b, &replica, "lg-b", &table, "new").await, 2);

    // The file of A still holds "old" under epoch 1. B shipped epoch 2.
    let runtime = a.join("fleet").join("mark.harvest.db");
    assert_eq!(runtime_row(&runtime), "old");
    let fleet = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    assert_eq!(fleet.tenant().unwrap().epoch, Some(3));
    assert_eq!(runtime_row(&runtime), "new");
    assert_eq!(
        autumn_harvest_sqlite::fleet_epoch::read(&runtime).unwrap(),
        3
    );
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_loses_its_slots_is_fenced_and_keeps_them_closed() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let table = Arc::new(Table::default());
    let fleet = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();
    assert!(fleet.fence().reason().is_none());

    // zerg moved the tenant without this host.
    table.give_to("lg-z");
    let why = tokio::time::timeout(Duration::from_secs(30), fleet.fence().wait())
        .await
        .expect("the fence rises");
    assert!(why.contains("epoch"), "{why}");
    fleet.close().await;
    // A fenced host releases nothing: the slots stay with the new host.
    assert_eq!(table.live(), vec![String::from("lg-z")]);
}

/// Waits until the tenant serves under `epoch` again: its local lease runs,
/// and its database is open in the fleet with nothing draining.
pub(super) async fn wait_serving(fleet: &Durability, epoch: u64) {
    let key = fleet.tenant().unwrap().key.clone();
    let serving = async {
        loop {
            let live = fleet
                .databases
                .ownership()
                .and_then(|ownership| ownership.epoch_for(key.routing_slot()))
                .map(autumn_web::lock::FencingToken::get);
            let stats = fleet.databases.stats();
            if live == Some(epoch) && stats.open == 1 && stats.draining == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), serving)
        .await
        .expect("the tenant serves again");
}

/// The log lines of a test runtime, so a failure can say why.
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// A runtime of several threads whose every thread logs to `captured`,
/// and the log for the thread that calls `block_on`. The engine says only
/// in its log why a close lets a lease lapse instead of a release.
fn logged_runtime(captured: &Captured) -> (tokio::runtime::Runtime, tracing::Dispatch) {
    let writer = captured.clone();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let threads = dispatch.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .on_thread_start(move || {
            // The guard lives as long as the thread of the runtime.
            std::mem::forget(tracing::dispatcher::set_default(&threads));
        })
        .build()
        .unwrap();
    (runtime, dispatch)
}

#[test]
fn a_lease_that_lapses_in_a_pause_renews_and_the_host_serves_on() {
    let captured = Captured::default();
    let (runtime, dispatch) = logged_runtime(&captured);
    // The close runs on this thread, so its log goes to `captured` too.
    let _logged = tracing::dispatcher::set_default(&dispatch);
    let live = runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let replica = dir.path().join("replica");
        let volume = dir.path().join("volume");
        let table = Arc::new(Table::default());
        let fleet = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();

        // The Sprite sleeps: no renewal lands, and the local lease runs out.
        // zerg still holds the slot for this host.
        table.set_offline(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(fleet.fence().reason(), None);

        // The Sprite wakes. The host renews under its own epoch, opens its
        // tenant again, and never stops.
        table.set_offline(false);
        wait_serving(&fleet, 1).await;
        assert_eq!(fleet.fence().reason(), None);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(fleet.fence().reason(), None);
        fleet.close().await;
        table.live()
    });
    drop(runtime);
    // A host that served on releases its slots at close. The log says why
    // a close let the lease lapse instead.
    let log = captured.text();
    assert!(live.is_empty(), "{live:?}\n{log}");
}

/// The engine line of a close that finds the volume lock busy.
const SKIPPED: &str = "another process on this volume serves; not released";

/// Opens a host with a lease that outlives the test. Slots that are free
/// after the close were then released, and did not lapse.
async fn open_long_lease(volume: &Path, replica: &Path, table: &Arc<Table>) -> Durability {
    let mut config = owned(volume, replica, "lg-a");
    config.ownership.as_mut().unwrap().lease_secs = 600;
    let store: Arc<dyn SlotOwnershipStore> = Arc::clone(table) as Arc<dyn SlotOwnershipStore>;
    Durability::open_with(&config, &volume.join("lg.db"), &mark(), Some(store))
        .await
        .unwrap()
}

/// Holds the volume lock of the fleet in `root` shared, as a forked child
/// that has not reached its exec does.
fn hold_volume(root: &Path) -> std::fs::File {
    let lock = std::fs::File::open(root.join(release::VOLUME_LOCK)).unwrap();
    lock.lock_shared().unwrap();
    lock
}

/// Closes a host while another holder has the volume lock of the fleet in
/// `<volume>/fleet/<part>`. The holder lets go once the engine skipped the
/// release, when `lets_go`. Returns the live leases and the log.
fn close_with_a_busy_volume(part: &str, lets_go: bool) -> (Vec<String>, String) {
    let captured = Captured::default();
    let (runtime, dispatch) = logged_runtime(&captured);
    let _logged = tracing::dispatcher::set_default(&dispatch);
    let live = runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let volume = dir.path().join("volume");
        let table = Arc::new(Table::default());
        let fleet = open_long_lease(&volume, &dir.path().join("replica"), &table).await;
        #[cfg(feature = "aletheia")]
        drop(memory::tests::open_store(&fleet).await);
        let lock = hold_volume(&volume.join("fleet").join(part));
        let log = captured.clone();
        let holder = tokio::spawn(async move {
            while !(lets_go && log.text().contains(SKIPPED)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            drop(lock);
        });
        fleet.close().await;
        holder.abort();
        table.live()
    });
    drop(runtime);
    (live, captured.text())
}

/// Issue #366. A child that another thread forks holds the volume lock
/// until it execs. The close waits for it, and releases the slots.
#[test]
fn a_volume_lock_that_a_child_holds_for_a_moment_does_not_keep_the_slots() {
    let (live, log) = close_with_a_busy_volume("", true);
    assert!(log.contains(SKIPPED), "{log}");
    assert!(live.is_empty(), "{live:?}\n{log}");
}

/// The memory fleet has a volume lock of its own.
#[cfg(feature = "aletheia")]
#[test]
fn a_memory_lock_that_a_child_holds_for_a_moment_does_not_keep_the_slots() {
    let (live, log) = close_with_a_busy_volume(MEMORY_DIR, true);
    assert!(log.contains(SKIPPED), "{log}");
    assert!(live.is_empty(), "{live:?}\n{log}");
}

/// A new `lg serve` on the volume holds the same slots under the same host
/// name. The old process must not release them.
#[test]
fn a_process_that_serves_the_volume_keeps_the_slots() {
    let (live, log) = close_with_a_busy_volume("", false);
    assert_eq!(live, vec![String::from("lg-a")], "{log}");
}

/// zerg reads a release as the proof of the last ship. Writes that did not
/// ship keep the slots, though nobody else holds the volume lock.
#[tokio::test(flavor = "multi_thread")]
async fn writes_that_did_not_ship_keep_the_slots() {
    let dir = tempfile::tempdir().unwrap();
    let (volume, replica) = (dir.path().join("volume"), dir.path().join("replica"));
    let table = Arc::new(Table::default());
    let fleet = open_long_lease(&volume, &replica, &table).await;
    let tenant = fleet.tenant().unwrap().path().to_path_buf();
    // The replica goes away: a file stands in the place of its folder.
    if replica.exists() {
        std::fs::remove_dir_all(&replica).unwrap();
    }
    std::fs::write(&replica, b"gone").unwrap();
    write_runtime(&tenant, "not shipped");
    fleet.close().await;
    assert_eq!(table.live(), vec![String::from("lg-a")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lapsed_lease_that_another_host_took_fences_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let table = Arc::new(Table::default());
    let fleet = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();
    table.set_offline(true);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(fleet.fence().reason(), None);

    // zerg moved the tenant while this host slept. The renewal fails.
    table.give_to("lg-z");
    table.set_offline(false);
    let why = tokio::time::timeout(Duration::from_secs(30), fleet.fence().wait())
        .await
        .expect("the fence rises");
    assert!(why.contains("epoch"), "{why}");
    fleet.close().await;
    assert_eq!(table.live(), vec![String::from("lg-z")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_stamped_by_a_newer_claim_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let runtime = volume.join("fleet").join("mark.harvest.db");
    std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
    autumn_harvest_sqlite::SqliteRuntime::open_replicated(&runtime)
        .unwrap()
        .raise_fleet_epoch(9)
        .unwrap();
    let table = Arc::new(Table::default());
    let error = open_owned(&volume, &replica, "lg-a", &table)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("newer than the claim"),
        "{error:#}"
    );
}

/// A restored tenant keeps its mail and calendar connections.
#[cfg(feature = "oauth")]
#[tokio::test(flavor = "multi_thread")]
async fn the_oauth_connections_come_back_from_the_replica() {
    use crate::oauth::tests::{access_token, assert_sealed, import, section, start, start_in};
    use san_mateo::MemoryTransport;
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let first = dir.path().join("volume-a");
    let db = first.join("lg.db");
    let mut google = section("google", Some("LG_ACME_SECRET"));
    google.integrations[0].key = String::from("google");
    let fake = MemoryTransport::new();
    // The home of mark holds a san-mateo.db from before the fleet.
    std::fs::create_dir_all(&first).unwrap();
    let local = start(&db, &google, &fake).await.unwrap();
    import(&local, "google", "at-google", "mark").await;
    local.stop().await;

    let fleet = Durability::open(&config(&first, &replica, true), &db, &mark(), None)
        .await
        .unwrap();
    let tenant = fleet.tenant().unwrap().path().to_path_buf();
    let moved = start_in(&db, &tenant, &google, &fake).await.unwrap();
    assert_eq!(
        access_token(&moved, "google", "c-1").await.unwrap(),
        "at-google"
    );
    moved.stop().await;
    assert!(!crate::oauth::path_for(&db).exists());
    fleet.close().await;

    // The volume is lost. A new one has no fleet and no san-mateo.db.
    let second = dir.path().join("volume-b");
    let db = second.join("lg.db");
    let fleet = Durability::open(&config(&second, &replica, true), &db, &mark(), None)
        .await
        .unwrap();
    let tenant = fleet.tenant().unwrap().path().to_path_buf();
    // The restored file holds each secret sealed, never in plain text.
    assert_sealed(&tenant, "at-google");
    let back = start_in(&db, &tenant, &google, &fake).await.unwrap();
    let entries = back.list().await.unwrap();
    assert_eq!(entries.len(), 1, "the connection came back");
    assert_eq!(entries[0].integration, "google");
    assert_eq!(
        access_token(&back, "google", "c-1").await.unwrap(),
        "at-google"
    );
    // The mail and calendar tools send with the token that came back.
    #[cfg(feature = "google")]
    {
        use littleguy_tools::google::{ApiRequest, GoogleApi};
        let base = crate::oauth::tests::GOOGLE;
        let mail = format!("{base}/gmail/v1/users/me/messages");
        let calendar = format!("{base}/calendar/v3/calendars/primary/events");
        for url in [&mail, &calendar] {
            fake.reply(
                "GET",
                url,
                san_mateo::transport::HttpResponse::json(200, &json!({})),
            );
        }
        let api = back.google("google");
        for endpoint in [
            "/gmail/v1/users/me/messages",
            "/calendar/v3/calendars/primary/events",
        ] {
            let request = ApiRequest {
                method: "GET",
                endpoint: endpoint.to_owned(),
                params: Vec::new(),
                body: None,
            };
            assert_eq!(
                api.send_with(request, littleguy_core::grant_reach::Reach::Full)
                    .await
                    .unwrap()
                    .status,
                200
            );
        }
        for url in [&mail, &calendar] {
            let sent = fake.requests_to(url);
            assert_eq!(
                sent[0].header_value("authorization"),
                Some("Bearer at-google")
            );
        }
    }
    back.stop().await;
    fleet.close().await;
}

#[tokio::test]
async fn a_lapse_holds_the_sprite_until_its_cap() {
    let start = Instant::now();
    let mut hold = LapseHold::start(start);
    assert!(hold.guard.is_some(), "a lapse holds at once");
    let mut now = start;
    // Polls each five seconds, until two minutes of awake time pass.
    for _ in 0..23 {
        now += FENCE_POLL;
        assert!(!hold.poll(now), "the hold stays under its cap");
        assert!(hold.guard.is_some());
    }
    now += FENCE_POLL;
    assert!(hold.poll(now), "the hold lets go at its cap");
    assert!(hold.guard.is_none());
    now += FENCE_POLL;
    assert!(!hold.poll(now), "the hold lets go once");
    assert!(hold.guard.is_none());
}

#[tokio::test]
async fn a_pass_of_the_watch_holds_only_under_the_lapse_cap() {
    assert!(pass_holds(None), "a serving host holds each pass");
    let start = Instant::now();
    let mut hold = LapseHold::start(start);
    assert!(pass_holds(Some(&hold)), "a lapse under its cap holds");
    let mut now = start;
    for _ in 0..30 {
        now += FENCE_POLL;
        hold.poll(now);
    }
    assert!(
        !pass_holds(Some(&hold)),
        "a lapse past its cap holds no pass, so zerg down lets the Sprite pause"
    );
    now += Duration::from_secs(600);
    hold.poll(now);
    assert!(pass_holds(Some(&hold)), "the next wake holds again");
}

#[tokio::test]
async fn a_pause_gives_the_next_wake_a_hold_of_its_own() {
    let start = Instant::now();
    let mut hold = LapseHold::start(start);
    let mut now = start;
    for _ in 0..30 {
        now += FENCE_POLL;
        hold.poll(now);
    }
    assert!(hold.guard.is_none(), "the cap passed");
    // The Sprite pauses for ten minutes, and a hook wakes it.
    now += Duration::from_secs(600);
    assert!(!hold.poll(now));
    assert!(hold.guard.is_some(), "the wake holds again");
}

#[tokio::test]
async fn a_slow_renewal_counts_as_awake_time() {
    let start = Instant::now();
    let mut hold = LapseHold::start(start);
    // Each poll waits five seconds and a renewal that times out after twenty.
    let mut now = start;
    let mut let_go = false;
    for _ in 0..5 {
        now += FENCE_POLL + Duration::from_secs(20);
        let_go |= hold.poll(now);
    }
    assert!(let_go, "five slow polls pass the cap of two minutes");
}

/// A replica whose list fails while it is down, as after a pause that
/// dropped the connection.
struct Cut {
    inner: autumn_web::replication::FileDestination,
    down: AtomicBool,
}

impl ReplicaDestination for Cut {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn put(&self, key: &str, body: &[u8]) -> Result<(), DestinationError> {
        self.inner.put(key, body)
    }
    fn put_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.put_file(key, path)
    }
    fn get(&self, key: &str) -> Result<Vec<u8>, DestinationError> {
        self.inner.get(key)
    }
    fn get_to_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.get_to_file(key, path)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, DestinationError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(DestinationError::Io {
                op: "list",
                detail: String::from("the pause dropped the connection"),
            });
        }
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<(), DestinationError> {
        self.inner.delete(key)
    }
}

#[tokio::test]
async fn a_runtime_that_did_not_ship_holds_the_sprite_for_its_retry() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("lg.db");
    write_runtime(&runtime, "kept");
    let cut = Arc::new(Cut {
        inner: autumn_web::replication::FileDestination::new(dir.path().join("replica")).unwrap(),
        down: AtomicBool::new(true),
    });
    let destination = Arc::clone(&cut) as Arc<dyn ReplicaDestination>;
    let volume = dir.path().join("volume");
    let settings = ReplicationSettings {
        database_path: runtime.clone(),
        root: String::from("lg/runtime"),
        ..runtime_settings(&replication_settings(
            &config(&volume, dir.path(), true),
            &volume,
        ))
    };
    let status = Arc::new(ReplicationStatus::new(destination.describe()));
    let mut replicator =
        Replicator::new(settings, Arc::clone(&destination), status).with_epoch(Some(1));
    let mut files = workspace::Shipper::new(workspace::Place::new(destination, "lg", &runtime));
    let mut shipped = Shipped {
        replica: RUNTIME,
        copied: None,
        hold: ship_hold::ShipHold::default(),
    };
    assert!(!ship_pass(
        &mut replicator,
        &mut files,
        &mark(),
        &mut shipped
    ));
    assert!(shipped.hold.holds(), "the retry needs the Sprite awake");
    cut.down.store(false, Ordering::SeqCst);
    ship_pass(&mut replicator, &mut files, &mark(), &mut shipped);
    assert!(!shipped.hold.holds(), "a ship that works lets go");
}

/// A ship that checkpointed names what it did. A ship that only uploaded
/// frames held no lock of the file, so it names nothing.
#[test]
fn a_ship_names_its_checkpoint_or_snapshot() {
    let mut report = TickReport::default();
    assert_eq!(ship_kind(&report), None);
    report.segments = 1;
    assert_eq!(ship_kind(&report), None);
    report.checkpointed = true;
    assert_eq!(ship_kind(&report), Some(ShipKind::Checkpoint));
    report.snapshot_taken = true;
    assert_eq!(ship_kind(&report), Some(ShipKind::Snapshot));
}

/// A slow ship that checkpointed goes on the slow page, so a busy drive of
/// the engine can be set beside it.
#[test]
fn a_slow_checkpoint_goes_on_the_slow_page() {
    use littleguy_stores::sql_profile::{DbName, SlowKind, global};
    let owner = OwnerName::new("mark").unwrap();
    let report = TickReport {
        checkpointed: true,
        ..TickReport::default()
    };
    let took = global().slow() + Duration::from_secs(7);
    note_ship(&owner, &report, took);
    // The profiler serves the whole test process, so count only this ship.
    let ours = || {
        global()
            .snapshot()
            .slow_list
            .iter()
            .filter(|slow| {
                slow.kind == SlowKind::Checkpoint
                    && slow.db == DbName::Runtime
                    && slow.took == took
                    && slow.site.as_deref() == Some("replicator checkpoint")
            })
            .count()
    };
    assert_eq!(ours(), 1);
    // A ship that did not checkpoint adds nothing.
    note_ship(&owner, &TickReport::default(), took);
    assert_eq!(ours(), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn startup_keeps_the_opening_epoch_when_the_lease_lapses() {
    // Stall the single runtime thread after store preparation so no renewal
    // can run before startup records the epoch. The test lease lasts 3s.
    static STALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    struct Stall;
    impl std::io::Write for Stall {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if String::from_utf8_lossy(bytes).contains("the tenant database is open") {
                std::thread::sleep(Duration::from_secs(4));
                STALLED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let log = tracing_subscriber::fmt().with_writer(|| Stall).finish();
    let _guard = tracing::subscriber::set_default(log);
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("volume");
    let replica = dir.path().join("replica");
    let table = Arc::new(Table::default());
    let fleet = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();
    let epoch = fleet.tenant().unwrap().epoch;
    assert!(STALLED.load(std::sync::atomic::Ordering::Relaxed));
    fleet.close().await;
    assert_eq!(epoch, Some(1));
}

/// A forced move can recover the last shipped row, not the final local write.
#[tokio::test(flavor = "multi_thread")]
async fn forced_move_after_failed_ship_recovers_only_the_shipped_row() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let saved = dir.path().join("saved");
    let (a, b) = (dir.path().join("volume-a"), dir.path().join("volume-b"));
    let table = Arc::new(Table::default());
    serve_once(&a, &replica, "lg-a", &table, "shipped").await;
    let fleet = open_long_lease(&a, &replica, &table).await;
    let runtime = fleet.tenant().unwrap().runtime().to_path_buf();
    std::fs::rename(&replica, &saved).unwrap();
    std::fs::write(&replica, b"offline").unwrap();
    write_runtime(&runtime, "local");
    fleet.close().await;
    assert_eq!(table.live(), vec![String::from("lg-a")]);
    assert_eq!(runtime_row(&runtime), "local");

    std::fs::remove_file(&replica).unwrap();
    std::fs::rename(&saved, &replica).unwrap();
    table.give_to("lg-b");
    let fleet = open_owned(&b, &replica, "lg-b", &table).await.unwrap();
    assert_eq!(runtime_row(fleet.tenant().unwrap().runtime()), "shipped");
    fleet.close().await;
}

/// The runtime of a side thread ships while it is open, and a host with an
/// empty volume gets it back with the files of the thread. Another thread
/// keeps a file of its own.
#[cfg(feature = "subthreads")]
#[tokio::test(flavor = "multi_thread")]
async fn the_file_of_a_side_thread_follows_its_tenant() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("volume-a"), dir.path().join("volume-b"));
    let table = Arc::new(Table::default());
    let snapshot = |file: &Path| {
        let key = format!("{:016x}-{}", 2, "b".repeat(64));
        crate::tools::workspace_for(file)
            .join("a".repeat(64))
            .join(key)
    };
    let base = |file: &Path| {
        let key = format!("{:016x}-{}", 1, "d".repeat(64));
        crate::tools::workspace_for(file)
            .join("c".repeat(64))
            .join(key)
    };

    let fleet = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    let files = fleet.subthread_files().unwrap();
    for (folder, value) in [("1-10", "one"), ("2-20", "two")] {
        let file = a.join("threads").join(folder).join("lg.db");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        files.settle(folder, &file).unwrap();
        let open = autumn_harvest_sqlite::SqliteRuntime::open_replicated(&file).unwrap();
        let shipping = files.ship(folder, &file).unwrap();
        write_runtime(&file, value);
        let saved = snapshot(&file);
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        std::fs::write(&saved, format!("\"{value}\"")).unwrap();
        drop(open);
        // The drop ships what the last tick did not see.
        drop(shipping);
        // The main chat takes the files of a thread that rests.
        let taken = base(&file);
        std::fs::create_dir_all(taken.parent().unwrap()).unwrap();
        std::fs::write(&taken, format!("\"base {value}\"")).unwrap();
        files.ship_workspace(folder, &file).unwrap();
    }
    fleet.close().await;

    let fleet = open_owned(&b, &replica, "lg-b", &table).await.unwrap();
    let files = fleet.subthread_files().unwrap();
    for (folder, value) in [("1-10", "one"), ("2-20", "two")] {
        let file = b.join("threads").join(folder).join("lg.db");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        files.settle(folder, &file).unwrap();
        assert_eq!(runtime_row(&file), value);
        let saved = std::fs::read_to_string(snapshot(&file)).unwrap();
        assert_eq!(saved, format!("\"{value}\""));
        let taken = std::fs::read_to_string(base(&file)).unwrap();
        assert_eq!(taken, format!("\"base {value}\""));
    }
    fleet.close().await;
}

/// The WAL of the runtime goes into the main file in steps while it ships
/// (ADR `the-runtime-folds-its-log-in-steps`). The replica keeps its one
/// generation, and it restores each row.
#[tokio::test(flavor = "multi_thread")]
async fn the_wal_of_the_runtime_folds_while_it_ships() {
    const ROWS: i64 = 60;
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume-a");
    let durable = Durability::open(
        &config(&volume, &replica, true),
        &volume.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let runtime = durable.tenant().unwrap().runtime().to_path_buf();
    write_runtime(&runtime, "kept");
    let writer = littleguy_stores::connect_shared(&runtime).unwrap();
    let mut copied = durable.ship_runtime().unwrap();
    tokio::time::timeout(Duration::from_secs(30), copied.wait_for(|done| *done))
        .await
        .unwrap()
        .unwrap();
    let size = || std::fs::metadata(&runtime).unwrap().len();
    let before = size();
    // 7.5 MiB: the replicator folds nothing before 16 MiB.
    for _ in 0..ROWS {
        writer
            .execute("INSERT INTO lg_test VALUES (zeroblob(131072))", [])
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let grown = size() - before;
    assert!(grown > 2 << 20, "the main file grew by {grown} bytes");
    drop(writer);
    durable.close().await;
    let snapshots = files_under(&replica)
        .into_iter()
        .filter(|file| file.contains("/harvest/") && file.ends_with("snapshot.json"))
        .count();
    assert_eq!(snapshots, 1, "a fold made the replica start over");

    let volume = dir.path().join("volume-b");
    let durable = Durability::open(
        &config(&volume, &replica, true),
        &volume.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap();
    let conn = rusqlite::Connection::open(durable.tenant().unwrap().runtime()).unwrap();
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM lg_test", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, ROWS + 1);
    drop(conn);
    durable.close().await;
}
