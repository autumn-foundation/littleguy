use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
use littleguy_core::S3Replica;
use littleguy_stores::SqliteStores;
use serde_json::json;

use super::*;

fn owner(name: &str) -> OwnerName {
    OwnerName::new(String::from(name)).unwrap()
}

fn mark() -> OwnerName {
    owner("mark")
}

fn config(volume: &Path, replica: &Path, restore_missing: bool) -> FleetConfig {
    FleetConfig {
        root: Some(volume.join("fleet")),
        restore_missing,
        rpo_secs: 2,
        replica: Replica::Path(replica.to_path_buf()),
        tenants: Vec::new(),
    }
}

fn scope(owner: &OwnerName) -> MemoryScope {
    MemoryScope::new(format!("agent:assistant/{owner}"))
}

async fn entries(stores: &SqliteStores, owner: &OwnerName) -> Vec<String> {
    let blocks = MemoryStore::load(stores, &scope(owner)).await.unwrap();
    blocks
        .into_iter()
        .find(|block| block.label == "memory")
        .unwrap()
        .entries
}

/// Writes one row of each store in the tenant database at `path`.
async fn remember(path: &Path, owner: &OwnerName, fact: &str) {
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
        .record_approval("c", "run_code", &json!({"a": 1}), "ask")
        .unwrap();
}

/// The files under `dir`, as paths relative to it, sorted.
fn files_under(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let Ok(relative) = path.strip_prefix(base) {
                out.push(relative.display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn one_fleet_holds_a_tenant_for_each_owner() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let owners = [mark(), owner("ana")];
    let fleet = Fleet::open(
        &config(&volume, &replica, false),
        &volume.join("lg.db"),
        &owners,
    )
    .await
    .unwrap();
    let root = volume.join("fleet");
    assert_eq!(fleet.root(), root);
    let mark_tenant = fleet.tenant(&mark()).unwrap();
    let ana_tenant = fleet.tenant(&owner("ana")).unwrap();
    assert_eq!(mark_tenant.path(), root.join("mark.db"));
    assert_eq!(mark_tenant.runtime(), root.join("mark.harvest.db"));
    assert_eq!(ana_tenant.path(), root.join("ana.db"));
    assert_eq!(ana_tenant.owner(), &owner("ana"));
    assert!(fleet.tenant(&owner("bo")).is_none());
    remember(mark_tenant.path(), &mark(), "Mark drinks tea").await;
    remember(ana_tenant.path(), &owner("ana"), "Ana drinks coffee").await;
    let (mark_db, ana_db) = (
        mark_tenant.path().to_path_buf(),
        ana_tenant.path().to_path_buf(),
    );
    fleet.close().await;

    // Each owner reads only its own rows.
    let mark_stores = SqliteStores::open_shared(&mark_db).unwrap();
    assert_eq!(
        entries(&mark_stores, &mark()).await,
        vec![String::from("Mark drinks tea")]
    );
    let ana_stores = SqliteStores::open_shared(&ana_db).unwrap();
    assert_eq!(
        entries(&ana_stores, &owner("ana")).await,
        vec![String::from("Ana drinks coffee")]
    );
    // Each tenant ships under its own key.
    let shipped = files_under(&replica);
    for name in ["mark", "ana"] {
        let prefix = format!("littleguy/fleet/tenant/{name}/");
        assert!(
            shipped.iter().any(|file| file.starts_with(&prefix)),
            "no replica under {prefix}: {shipped:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_comes_back_from_the_replica_on_a_new_volume() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let first = dir.path().join("volume-a");
    let owners = [mark(), owner("ana")];
    let fleet = Fleet::open(
        &config(&first, &replica, true),
        &first.join("lg.db"),
        &owners,
    )
    .await
    .unwrap();
    remember(
        fleet.tenant(&mark()).unwrap().path(),
        &mark(),
        "Mark drinks tea",
    )
    .await;
    remember(
        fleet.tenant(&owner("ana")).unwrap().path(),
        &owner("ana"),
        "Ana drinks coffee",
    )
    .await;
    fleet.close().await;

    // The volume is lost. A new one has no fleet at all.
    let second = dir.path().join("volume-b");
    let fleet = Fleet::open(
        &config(&second, &replica, true),
        &second.join("lg.db"),
        &owners,
    )
    .await
    .unwrap();
    let tenant = fleet.tenant(&owner("ana")).unwrap();
    assert!(tenant.path().starts_with(second.join("fleet")));
    let stores = SqliteStores::open_shared(tenant.path()).unwrap();
    assert_eq!(
        entries(&stores, &owner("ana")).await,
        vec![String::from("Ana drinks coffee")]
    );
    assert!(stores.was_sent("brief:1").unwrap());
    assert_eq!(stores.approval(1).unwrap().unwrap().tool, "run_code");
    drop(stores);
    fleet.close().await;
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
        prefix: Some(String::from(F1_PREFIX)),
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
    let fleet = Fleet::open(
        &config(&volume, &replica, false),
        &volume.join("lg.db"),
        &[mark()],
    )
    .await
    .unwrap();
    // The same file opens, with its rows, and nothing else ran first.
    assert_eq!(fleet.tenant(&mark()).unwrap().path(), path);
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
    let fleet = Fleet::open(
        &config(&second, &replica, true),
        &second.join("lg.db"),
        &[mark()],
    )
    .await
    .unwrap();
    let stores = SqliteStores::open_shared(fleet.tenant(&mark()).unwrap().path()).unwrap();
    assert_eq!(
        entries(&stores, &mark()).await,
        vec![String::from("Mark drinks tea")]
    );
    drop(stores);
    fleet.close().await;
    // From now on, the tenant ships under the key of the fleet.
    assert!(
        files_under(&replica)
            .iter()
            .any(|file| file.starts_with("littleguy/fleet/tenant/mark/"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopen_on_the_same_volume_keeps_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    // The default root is `fleet` beside the database.
    let fleet = FleetConfig {
        root: None,
        ..config(&volume, &replica, false)
    };
    let db = volume.join("lg.db");
    let opened = Fleet::open(&fleet, &db, &[mark()]).await.unwrap();
    let path = opened.tenant(&mark()).unwrap().path().to_path_buf();
    assert!(path.starts_with(volume.join(FLEET_DIR)));
    remember(&path, &mark(), "Mark drinks tea").await;
    opened.close().await;

    let opened = Fleet::open(&fleet, &db, &[mark()]).await.unwrap();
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
    let fleet = Fleet::open(
        &config(&first, &replica, false),
        &first.join("lg.db"),
        &[mark()],
    )
    .await
    .unwrap();
    remember(fleet.tenant(&mark()).unwrap().path(), &mark(), "tea").await;
    fleet.close().await;

    let second = dir.path().join("volume-b");
    let fleet = Fleet::open(
        &config(&second, &replica, false),
        &second.join("lg.db"),
        &[mark()],
    )
    .await
    .unwrap();
    let stores = SqliteStores::open_shared(fleet.tenant(&mark()).unwrap().path()).unwrap();
    assert!(!stores.was_sent("brief:1").unwrap());
    drop(stores);
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replica_without_its_keys_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = FleetConfig {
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
        tenants: Vec::new(),
    };
    let error = Fleet::open(&fleet, &dir.path().join("lg.db"), &[mark()])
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
    assert_eq!(settings.root, REPLICA_BASE);
    assert_eq!(settings.sync_interval, Duration::from_secs(1));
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
    let error = Fleet::open(&fleet, &dir.path().join("lg.db"), &[owner("Mark")])
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("tenant name"),
        "a plain error"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_tenants_with_one_owner_fail_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = config(dir.path(), &dir.path().join("replica"), false);
    let error = Fleet::open(&fleet, &dir.path().join("lg.db"), &[mark(), mark()])
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("two tenants"), "{error:#}");
}

#[test]
fn the_runtime_moves_into_the_fleet_once() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("lg.db");
    let new = dir.path().join("fleet").join("mark.harvest.db");
    // Nothing to move.
    assert!(!adopt_runtime(&old, &new).unwrap());
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&old).unwrap());
    assert!(adopt_runtime(&old, &new).unwrap());
    assert!(!old.exists());
    assert!(new.exists());
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&new).unwrap());
    // A second start finds the runtime in the fleet.
    assert!(!adopt_runtime(&old, &new).unwrap());
    // An old file beside a moved one stays where it is.
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&old).unwrap());
    assert!(!adopt_runtime(&old, &new).unwrap());
    assert!(old.exists());
}

#[test]
fn a_running_daemon_stops_the_move() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("lg.db");
    let new = dir.path().join("fleet").join("mark.harvest.db");
    let held = autumn_harvest_sqlite::SqliteRuntime::open(&old).unwrap();
    assert!(adopt_runtime(&old, &new).is_err());
    assert!(old.exists());
    assert!(!new.exists());
    drop(held);
}
