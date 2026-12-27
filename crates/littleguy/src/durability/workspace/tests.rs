use std::sync::atomic::{AtomicBool, Ordering};

use autumn_harvest::payload_codec::PayloadCodecs;
use autumn_harvest_agent::{Workspace, WorkspaceMount, WorkspaceRef, WorkspaceStore};
use autumn_web::replication::FileDestination;

use super::super::tests::{Table, config, files_under, mark, open_owned, write_runtime};
use super::super::{Durability, Tenant};
use super::*;

const SCOPE: &str = "agent:assistant/mark";
const TENANT: &str = "littleguy/tenants/mark";

/// A folder replica that refuses each put while `down` is set.
struct Flaky {
    inner: FileDestination,
    down: AtomicBool,
    puts: std::sync::atomic::AtomicUsize,
}

impl Flaky {
    fn admit(&self) -> Result<(), DestinationError> {
        self.puts.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            return Err(DestinationError::Io {
                op: "put",
                detail: String::from("the replica is down"),
            });
        }
        Ok(())
    }
}

impl ReplicaDestination for Flaky {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn put(&self, key: &str, body: &[u8]) -> Result<(), DestinationError> {
        self.admit()?;
        self.inner.put(key, body)
    }
    fn put_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.admit()?;
        self.inner.put_file(key, path)
    }
    fn get(&self, key: &str) -> Result<Vec<u8>, DestinationError> {
        self.inner.get(key)
    }
    fn get_to_file(&self, key: &str, path: &Path) -> Result<(), DestinationError> {
        self.inner.get_to_file(key, path)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, DestinationError> {
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<(), DestinationError> {
        self.inner.delete(key)
    }
}

fn flaky(replica: &Path) -> Arc<Flaky> {
    Arc::new(Flaky {
        inner: FileDestination::new(replica).unwrap(),
        down: AtomicBool::new(false),
        puts: std::sync::atomic::AtomicUsize::new(0),
    })
}

fn place(replica: &Arc<Flaky>, home: &Path) -> Place {
    let replica: Arc<dyn ReplicaDestination> = Arc::clone(replica) as Arc<dyn ReplicaDestination>;
    Place::new(replica, TENANT, &home.join("lg.db"))
}

fn plain(home: &Path) -> WorkspaceStore {
    crate::workspace_blobs::store(home.join("workspace"), PayloadCodecs::default())
}

/// Saves a workspace with one note, as an op of the engine does.
async fn save(store: &WorkspaceStore, generation: u64, text: &str) -> WorkspaceRef {
    let mut workspace = Workspace::default();
    workspace.write("notes/tea.md", text).unwrap();
    store.save(SCOPE, generation, &workspace).await.unwrap()
}

async fn note(store: &WorkspaceStore, head: &WorkspaceRef) -> String {
    let mount = WorkspaceMount {
        scope: String::from(SCOPE),
        head: Some(head.clone()),
        generation: 0,
    };
    let workspace = store.load(&mount).await.unwrap();
    workspace.read_text("notes/tea.md").unwrap().to_owned()
}

/// The keys in the replica, with no scope folder.
fn shipped(replica: &Path) -> Vec<String> {
    files_under(&replica.join(TENANT).join("workspace"))
        .iter()
        .map(|name| name.split_once('/').unwrap().1.to_owned())
        .collect()
}

#[tokio::test]
async fn an_old_snapshot_stays_until_the_runtime_ships_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let (replica, home) = (dir.path().join("replica"), dir.path().join("home"));
    let mut shipper = Shipper::new(place(&flaky(&replica), &home));
    let store = plain(&home);
    let old = save(&store, 5, "green").await;
    let on_disk = shipper.upload().unwrap();
    shipper.prune(&on_disk, true).unwrap();
    assert_eq!(shipped(&replica), [old.key()]);

    let new = save(&store, 6, "black").await;
    store.retain(SCOPE, &new).await.unwrap();
    let on_disk = shipper.upload().unwrap();
    // The runtime of the replica can still name the old one.
    shipper.prune(&on_disk, false).unwrap();
    assert_eq!(shipped(&replica), [old.key(), new.key()]);
    shipper.prune(&on_disk, true).unwrap();
    assert_eq!(shipped(&replica), [new.key()]);

    // A reset leaves its marker, and the snapshot goes.
    store.reset(SCOPE, 9).await.unwrap();
    let on_disk = shipper.upload().unwrap();
    shipper.prune(&on_disk, true).unwrap();
    assert_eq!(shipped(&replica), [format!("{:016x}-reset", 9)]);
}

#[tokio::test]
async fn a_snapshot_of_a_newer_host_and_an_empty_disk_delete_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let newer = save(&plain(&b), 8, "from b").await;
    Shipper::new(place(&flaky(&replica), &b)).upload().unwrap();

    let older = save(&plain(&a), 7, "from a").await;
    let mut shipper = Shipper::new(place(&flaky(&replica), &a));
    let on_disk = shipper.upload().unwrap();
    shipper.prune(&on_disk, true).unwrap();
    assert_eq!(shipped(&replica), [older.key(), newer.key()]);

    std::fs::remove_dir_all(a.join("workspace")).unwrap();
    let on_disk = shipper.upload().unwrap();
    shipper.prune(&on_disk, true).unwrap();
    assert_eq!(shipped(&replica), [older.key(), newer.key()]);
}

#[tokio::test]
async fn a_pass_sends_only_what_changed_and_no_scratch_file() {
    let dir = tempfile::tempdir().unwrap();
    let (replica, home) = (dir.path().join("replica"), dir.path().join("home"));
    let destination = flaky(&replica);
    let mut shipper = Shipper::new(place(&destination, &home));
    let head = save(&plain(&home), 5, "green").await;
    let scope = std::fs::read_dir(home.join("workspace"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(scope.join(format!("{}{SCRATCH}", head.key())), "half").unwrap();
    std::fs::write(home.join("workspace").join("notes.txt"), "mine").unwrap();
    shipper.upload().unwrap();
    shipper.upload().unwrap();
    assert_eq!(destination.puts.load(Ordering::SeqCst), 1);
    assert_eq!(shipped(&replica), [head.key()]);

    // The upgrade to an encrypted snapshot keeps the name.
    std::fs::write(scope.join(head.key()), "{\"another\":\"length\"}").unwrap();
    shipper.upload().unwrap();
    assert_eq!(destination.puts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_refused_upload_ships_at_the_next_pass() {
    let dir = tempfile::tempdir().unwrap();
    let (replica, home) = (dir.path().join("replica"), dir.path().join("home"));
    let destination = flaky(&replica);
    let mut shipper = Shipper::new(place(&destination, &home));
    let head = save(&plain(&home), 5, "green").await;
    destination.down.store(true, Ordering::SeqCst);
    let error = shipper.upload().unwrap_err();
    assert!(format!("{error:#}").contains("the replica is down"));
    destination.down.store(false, Ordering::SeqCst);
    shipper.upload().unwrap();
    assert_eq!(shipped(&replica), [head.key()]);
}

#[test]
fn a_name_from_the_replica_never_leaves_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (replica, home) = (dir.path().join("replica"), dir.path().join("home"));
    let root = replica.join(TENANT).join("workspace");
    for name in ["x/evil", "evil", &format!("{}/evil", "a".repeat(64))] {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "{}").unwrap();
    }
    place(&flaky(&replica), &home).pull().unwrap();
    assert!(!home.exists(), "{:?}", files_under(&home));
    for name in [
        format!("../{:016x}-reset", 1),
        format!("{}/../{:016x}-reset", "a".repeat(64), 1),
        format!("{}/{:016x}-reset{SCRATCH}", "a".repeat(64), 1),
    ] {
        assert_eq!(parts(&name), None, "{name}");
    }
}

#[cfg(feature = "sealed-keys")]
#[tokio::test]
async fn an_encrypted_workspace_opens_on_a_new_disk_with_the_same_ring() {
    use autumn_harvest::aead_codec::DataKey;

    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let ring = DataKey::generate().to_base64().to_string();
    let env: crate::house_keys::Env =
        Arc::new(move |name| (name == crate::house_keys::KEY_VAR).then(|| ring.clone()));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let open = |home: &Path| {
        let keys = crate::house_keys::HouseKeys::open(&home.join("lg.db"), &env).unwrap();
        crate::workspace_blobs::store(home.join("workspace"), keys.workspace_codecs())
    };
    let head = save(&open(&a), 5, "green").await;
    Shipper::new(place(&flaky(&replica), &a)).upload().unwrap();
    for file in files_under(&replica) {
        let bytes = std::fs::read(replica.join(&file)).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("Z3JlZW4"), "{file} is plain");
    }

    place(&flaky(&replica), &b).pull().unwrap();
    assert_eq!(note(&open(&b), &head).await, "green");

    // Without the key, the start stops before it makes another one.
    let key = replica.join(TENANT).join("workspace-key");
    let away = dir.path().join("key-away");
    std::fs::rename(&key, &away).unwrap();
    let c = dir.path().join("c");
    let error = place(&flaky(&replica), &c).pull().unwrap_err();
    assert!(format!("{error:#}").contains("is not there"), "{error:#}");
    // The files are on the disk already. The next start still gets the key.
    std::fs::rename(&away, &key).unwrap();
    place(&flaky(&replica), &c).pull().unwrap();
    assert_eq!(note(&open(&c), &head).await, "green");
}

/// Ships the workspace of `fleet` with its runtime, then closes.
async fn serve(fleet: Durability, value: &str) {
    let runtime = fleet.tenant().map(Tenant::runtime).unwrap().to_path_buf();
    let daemon = autumn_harvest_sqlite::SqliteRuntime::open_replicated(&runtime).unwrap();
    write_runtime(&runtime, value);
    fleet.ship_runtime().unwrap();
    drop(daemon);
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_workspace_comes_back_on_a_new_disk() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let open = async |home: &Path| {
        let config = config(home, &replica, true);
        Durability::open(&config, &home.join("lg.db"), &mark(), None).await
    };
    let fleet = open(&a).await.unwrap();
    let head = save(&plain(&a), 5, "green").await;
    serve(fleet, "a").await;

    let fleet = open(&b).await.unwrap();
    assert_eq!(note(&plain(&b), &head).await, "green");
    #[cfg(unix)]
    for file in files_under(&b.join("workspace")) {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::metadata(b.join("workspace").join(&file)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{file}");
    }
    fleet.close().await;

    // A disk that has its runtime keeps its own files: an owner can move
    // the folder away.
    std::fs::remove_dir_all(b.join("workspace")).unwrap();
    let fleet = open(&b).await.unwrap();
    assert!(!b.join("workspace").exists());
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_comes_back_gets_the_newer_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let table = Arc::new(Table::default());
    let fleet = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    save(&plain(&a), 5, "from a").await;
    serve(fleet, "a").await;

    let fleet = open_owned(&b, &replica, "lg-b", &table).await.unwrap();
    let store = plain(&b);
    let head = save(&store, 6, "from b").await;
    store.retain(SCOPE, &head).await.unwrap();
    serve(fleet, "b").await;
    assert_eq!(shipped(&replica), [head.key()]);

    // The runtime of A is stale, so the files of B come with the runtime.
    let fleet = open_owned(&a, &replica, "lg-a", &table).await.unwrap();
    assert_eq!(note(&plain(&a), &head).await, "from b");
    fleet.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_fails_when_the_workspace_does_not_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let open = async |home: &Path| {
        let config = config(home, &replica, true);
        Durability::open(&config, &home.join("lg.db"), &mark(), None).await
    };
    let fleet = open(&a).await.unwrap();
    save(&plain(&a), 5, "green").await;
    serve(fleet, "a").await;

    // A file in place of the folder stops the download.
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(b.join("workspace"), "in the way").unwrap();
    assert!(open(&b).await.is_err());
    std::fs::remove_file(b.join("workspace")).unwrap();
    // The runtime did not come back alone, so the next start does both.
    let fleet = open(&b).await.unwrap();
    assert_eq!(files_under(&b.join("workspace")).len(), 1);
    fleet.close().await;
}

/// The main chat has no files, so the sealed key comes back for the thread
/// alone.
#[cfg(all(feature = "subthreads", feature = "sealed-keys"))]
#[tokio::test]
async fn the_files_of_a_side_thread_ship_beside_it() {
    use autumn_harvest::aead_codec::DataKey;

    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let ring = DataKey::generate().to_base64().to_string();
    let env: crate::house_keys::Env =
        Arc::new(move |name| (name == crate::house_keys::KEY_VAR).then(|| ring.clone()));
    let thread_file = |home: &Path| home.join("threads/1-10/lg.db");
    let open = |home: &Path| {
        let keys = crate::house_keys::HouseKeys::open(&home.join("lg.db"), &env).unwrap();
        let folder = crate::tools::workspace_for(&thread_file(home));
        crate::workspace_blobs::store(folder, keys.workspace_codecs())
    };
    let of_thread = |home: &Path| {
        place(&flaky(&replica), home)
            .of_thread(&format!("{TENANT}/threads/1-10"), &thread_file(home))
    };
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(thread_file(&b).parent().unwrap()).unwrap();
    let head = save(&open(&a), 2, "green").await;
    Shipper::new(of_thread(&a)).upload().unwrap();
    let main = Shipper::new(place(&flaky(&replica), &a)).upload().unwrap();
    assert!(main.0.is_empty(), "the main chat ships its own files only");

    place(&flaky(&replica), &b).pull().unwrap();
    let store = open(&b);
    of_thread(&b).pull().unwrap();
    assert_eq!(note(&store, &head).await, "green");
}
