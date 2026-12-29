use std::sync::Arc;

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
use littleguy_core::embed::{Embedder, HashingEmbedder};
use littleguy_stores::SqliteStores;
use littleguy_stores::aletheia::{self, AletheiaStores};

use super::super::Durability;
use super::super::tests::{
    Table, config, files_under, keys_in, mark, open_owned, real, wait_serving,
};
use super::super::tests::{entries as tenant_entries, remember as tenant_remember};
use super::*;

fn embedder() -> Arc<dyn Embedder> {
    Arc::new(HashingEmbedder::default())
}

fn template() -> AletheiaDbConfig {
    aletheia::fleet_template(embedder().dimensions(), 0)
}

fn scope() -> MemoryScope {
    MemoryScope::new(String::from("agent:assistant/mark"))
}

/// Opens the memory of `durable` and runs the store on it.
pub(in crate::durability) async fn open_store(durable: &Durability) -> AletheiaStores {
    let opened = durable.open_memory(template()).await.unwrap();
    AletheiaStores::on_fleet(opened.db, &opened.data, embedder(), 0, opened.open_millis)
        .await
        .unwrap()
}

async fn remember(stores: &AletheiaStores, fact: &str) {
    let add = MemoryOp::Add {
        block: String::from("memory"),
        text: fact.to_owned(),
    };
    stores
        .apply(&scope(), add, &EditKey::new(fact))
        .await
        .unwrap();
}

async fn entries(stores: &AletheiaStores) -> Vec<String> {
    MemoryStore::load(stores, &scope())
        .await
        .unwrap()
        .into_iter()
        .find(|block| block.label == "memory")
        .map(|block| block.entries)
        .unwrap_or_default()
}

async fn open(volume: &Path, replica: &Path, restore_missing: bool) -> Durability {
    Durability::open(
        &config(volume, replica, restore_missing),
        &volume.join("lg.db"),
        &mark(),
        None,
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_ships_under_its_tenant_and_comes_back_on_a_new_volume() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let durable = open(&volume, &replica, false).await;
    let path = durable.memory_path().unwrap();
    assert_eq!(
        path,
        real(&volume.join("fleet")).join("memory/mark.aletheia")
    );
    // The host knows the path before the memory opens.
    let before = memory_path(
        &config(&volume, &replica, false),
        &volume.join("lg.db"),
        &mark(),
    );
    assert!(!memory_exists(&path));
    let stores = open_store(&durable).await;
    assert_eq!(real(&before), path);
    remember(&stores, "Mark drinks tea").await;
    drop(stores);
    durable.close().await;
    assert!(memory_exists(&path));
    assert!(path.join(DATA_DIR).is_dir());

    let shipped = files_under(&replica);
    assert!(
        shipped.iter().any(|file| {
            file.starts_with("littleguy/tenants/mark/memory/generations/")
                && file.ends_with("manifest.json")
        }),
        "no generation under littleguy/tenants/mark/memory/: {shipped:?}"
    );
    // The SQLite tenant keeps its own keys beside the memory.
    assert!(
        shipped
            .iter()
            .any(|file| file.starts_with("littleguy/tenants/mark/")
                && !file.starts_with("littleguy/tenants/mark/memory/")),
        "{shipped:?}"
    );

    // A new volume restores the memory before it opens.
    let fresh = dir.path().join("fresh");
    let durable = open(&fresh, &replica, true).await;
    let stores = open_store(&durable).await;
    assert_eq!(
        entries(&stores).await,
        vec![String::from("Mark drinks tea")]
    );
    drop(stores);
    durable.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_restore_a_new_volume_starts_with_an_empty_memory() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let durable = open(&dir.path().join("a"), &replica, false).await;
    let stores = open_store(&durable).await;
    remember(&stores, "Mark drinks tea").await;
    drop(stores);
    durable.close().await;

    let durable = open(&dir.path().join("b"), &replica, false).await;
    let stores = open_store(&durable).await;
    assert_eq!(entries(&stores).await, Vec::<String>::new());
    drop(stores);
    durable.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_opens_once_and_again_after_its_close() {
    let dir = tempfile::tempdir().unwrap();
    let durable = open(&dir.path().join("v"), &dir.path().join("r"), false).await;
    let stores = open_store(&durable).await;
    remember(&stores, "Mark drinks tea").await;
    let error = durable.open_memory(template()).await.unwrap_err();
    assert!(format!("{error:#}").contains("open already"), "{error:#}");
    drop(stores);
    durable.close_memory().await;
    // A close of a closed memory does nothing.
    durable.close_memory().await;
    let stores = open_store(&durable).await;
    assert_eq!(
        entries(&stores).await,
        vec![String::from("Mark drinks tea")]
    );
    drop(stores);
    durable.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_ships_under_the_epoch_of_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let table = Arc::new(Table::default());
    let durable = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();
    let epoch = durable.tenant().unwrap().epoch.unwrap();
    let stores = open_store(&durable).await;
    remember(&stores, "Mark drinks tea").await;
    drop(stores);
    let path = durable.memory_path().unwrap();
    durable.close().await;
    // The directory carries the epoch of the claim of the tenant.
    let identity: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("identity")).unwrap()).unwrap();
    assert_eq!(identity["epoch"], serde_json::json!(epoch));
    let marker = format!("littleguy/tenants/mark/memory/epochs/{epoch:020}");
    assert!(
        files_under(&replica).contains(&marker),
        "no epoch marker {marker}: {:?}",
        files_under(&replica)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_memory_with_a_newer_epoch_than_the_claim_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let table = Arc::new(Table::default());
    let durable = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();
    let path = durable.memory_path().unwrap();
    std::fs::create_dir_all(&path).unwrap();
    // Another host stamped the directory under a later claim.
    std::fs::write(
        path.join("identity"),
        serde_json::to_vec(&serde_json::json!({"name": "tenant:mark", "epoch": 99})).unwrap(),
    )
    .unwrap();
    let error = durable.open_memory(template()).await.unwrap_err();
    assert!(format!("{error:#}").contains("99"), "{error:#}");
    durable.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_loses_its_slots_is_fenced_with_its_memory_open() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let volume = dir.path().join("volume");
    let table = Arc::new(Table::default());
    let durable = open_owned(&volume, &replica, "lg-a", &table).await.unwrap();
    let stores = open_store(&durable).await;
    table.give_to("lg-z");
    let why = tokio::time::timeout(Duration::from_secs(30), durable.fence().wait())
        .await
        .expect("the fence rises");
    assert!(why.contains("epoch"), "{why}");
    drop(stores);
    durable.close().await;
}

#[test]
fn the_memory_of_a_tenant_sits_under_its_tenant_key() {
    let dir = tempfile::tempdir().unwrap();
    let (raw, f1) = keys_in(dir.path());
    let keys = MemoryKeys::new(Arc::new(f1), "littleguy");
    keys.put(
        "littleguy/fleet/tenant/mark/generations/a/manifest.json",
        b"m",
    )
    .unwrap();
    keys.put("littleguy/fleet/tenant/mark/epochs/1", b"e")
        .unwrap();
    assert_eq!(
        raw.get("littleguy/tenants/mark/memory/generations/a/manifest.json")
            .unwrap(),
        b"m"
    );
    assert_eq!(
        raw.get("littleguy/tenants/mark/memory/epochs/1").unwrap(),
        b"e"
    );
    // The keys of the tenant itself and of its runtime are no keys of the
    // memory.
    raw.put("littleguy/tenants/mark/generations/w/1", b"wal")
        .unwrap();
    raw.put("littleguy/tenants/mark/harvest/generations/h/1", b"h")
        .unwrap();
    raw.put("littleguy/tenants/mark/memoryless/x", b"x")
        .unwrap();
    assert_eq!(
        keys.list("littleguy/fleet/tenant/mark/").unwrap(),
        [
            "littleguy/fleet/tenant/mark/epochs/1",
            "littleguy/fleet/tenant/mark/generations/a/manifest.json"
        ]
    );
    assert_eq!(keys.list("littleguy/").unwrap().len(), 2);
    assert_eq!(keys.list("littleguy/fleet/tenant/").unwrap().len(), 2);
    assert_eq!(
        keys.list("littleguy/fleet/tenant/mark/epochs/").unwrap(),
        ["littleguy/fleet/tenant/mark/epochs/1"]
    );
    assert_eq!(
        keys.list("littleguy/fleet/tenant/ana/").unwrap(),
        Vec::<String>::new()
    );
    // A bare tenant key is the memory folder itself.
    keys.put("littleguy/fleet/tenant/bo", b"t").unwrap();
    assert_eq!(raw.get("littleguy/tenants/bo/memory").unwrap(), b"t");
    assert_eq!(
        keys.list("littleguy/fleet/tenant/bo").unwrap(),
        ["littleguy/fleet/tenant/bo"]
    );
    // A key outside the tenants keeps its place.
    keys.put("littleguy/fleet/slot/00001/x", b"s").unwrap();
    assert_eq!(raw.get("littleguy/fleet/slot/00001/x").unwrap(), b"s");
    // A file round trip and a delete use the memory key too.
    let file = dir.path().join("body");
    std::fs::write(&file, b"three").unwrap();
    keys.put_file("littleguy/fleet/tenant/ana/b", &file)
        .unwrap();
    assert_eq!(raw.get("littleguy/tenants/ana/memory/b").unwrap(), b"three");
    let back = dir.path().join("back");
    keys.get_to_file("littleguy/fleet/tenant/ana/b", &back)
        .unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), b"three");
    assert_eq!(keys.get("littleguy/fleet/tenant/ana/b").unwrap(), b"three");
    keys.delete("littleguy/fleet/tenant/ana/b").unwrap();
    assert!(raw.get("littleguy/tenants/ana/memory/b").is_err());
    assert_eq!(keys.describe(), raw.describe());
}

#[test]
fn a_move_forgets_the_position_of_the_last_backup() {
    let dir = tempfile::tempdir().unwrap();
    forget_backup(dir.path()).unwrap();
    let lsn = dir
        .path()
        .join(autumn_plugin_aletheiadb::fleet::SNAPSHOT_LSN_FILE);
    std::fs::write(&lsn, b"7").unwrap();
    forget_backup(dir.path()).unwrap();
    assert!(!lsn.exists());
    // A backup alone is a memory that the next open restores.
    assert!(!memory_exists(dir.path()));
    std::fs::write(
        dir.path()
            .join(autumn_plugin_aletheiadb::fleet::SNAPSHOT_FILE),
        b"b",
    )
    .unwrap();
    assert!(memory_exists(dir.path()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_memory_and_the_tenant_ship_on_after_a_lapsed_lease() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("volume-a"), dir.path().join("volume-b"));
    let table = Arc::new(Table::default());
    let durable = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    let stores = open_store(&durable).await;
    remember(&stores, "Mark drinks tea").await;

    // The Sprite sleeps through its lease, then wakes and renews.
    table.set_offline(true);
    tokio::time::sleep(Duration::from_secs(5)).await;
    table.set_offline(false);
    wait_serving(&durable, 1).await;
    assert_eq!(durable.fence().reason(), None);

    // The writes after the wake reach the replica too.
    remember(&stores, "Mark walks at noon").await;
    let tenant = durable.tenant().unwrap().path().to_path_buf();
    tenant_remember(&tenant, &mark(), "Mark reads the news").await;
    drop(stores);
    durable.close().await;

    let durable = open_owned(&b, &replica, "lg-b", &table).await.unwrap();
    let stores = open_store(&durable).await;
    assert_eq!(
        entries(&stores).await,
        vec![
            String::from("Mark drinks tea"),
            String::from("Mark walks at noon")
        ]
    );
    drop(stores);
    let tenant = SqliteStores::open_shared(durable.tenant().unwrap().path()).unwrap();
    assert_eq!(
        tenant_entries(&tenant, &mark()).await,
        vec![String::from("Mark reads the news")]
    );
    drop(tenant);
    durable.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_memory_ships_its_kept_backup_and_takes_no_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("volume");
    // The loop ships at a random time in the first interval. A long one
    // leaves each ship to this test.
    let config = DurabilityConfig {
        rpo_secs: 86_400,
        ..config(&volume, &dir.path().join("replica"), false)
    };
    let durable = Durability::open(&config, &volume.join("lg.db"), &mark(), None)
        .await
        .unwrap();
    let stores = open_store(&durable).await;
    let path = durable.memory_path().unwrap();
    let memory = durable.memory.lock().await;
    let (fleet, key) = memory
        .as_ref()
        .map(|memory| (memory.fleet.clone(), memory.key.clone()))
        .unwrap();
    drop(memory);
    remember(&stores, "Mark drinks tea").await;
    assert!(fleet.ship_now(&key).await.unwrap().generation.is_some());

    // The engine writes each new backup here first, so a folder in its
    // place fails each new backup.
    let block = path.join(format!(
        "{}.tmp",
        autumn_plugin_aletheiadb::fleet::SNAPSHOT_FILE
    ));
    std::fs::create_dir(&block).unwrap();
    let idle = fleet.ship_now(&key).await.unwrap();
    assert_eq!((idle.generation, idle.shipped), (None, 0));
    assert_eq!(idle.reused, 3, "the fleet saw each file of the backup");

    // A write brings a new backup.
    remember(&stores, "Mark walks at noon").await;
    assert!(fleet.ship_now(&key).await.is_err());
    std::fs::remove_dir(&block).unwrap();
    assert!(fleet.ship_now(&key).await.unwrap().generation.is_some());

    // So does a backup that is gone, and one whose position is gone.
    std::fs::remove_file(path.join(autumn_plugin_aletheiadb::fleet::SNAPSHOT_FILE)).unwrap();
    assert!(fleet.ship_now(&key).await.unwrap().generation.is_some());
    forget_backup(&path).unwrap();
    assert!(fleet.ship_now(&key).await.is_ok());
    assert!(
        path.join(autumn_plugin_aletheiadb::fleet::SNAPSHOT_LSN_FILE)
            .is_file()
    );
    drop(stores);
    durable.close().await;
}
