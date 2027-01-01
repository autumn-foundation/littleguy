use std::path::Path;

use autumn_harvest::aead_codec::{AeadCodec, DataKey};
use autumn_harvest_agent::{Workspace, WorkspaceMount, WorkspaceRef};

use super::*;

const SCOPE: &str = "agent:mark";

fn keyed(byte: u8) -> PayloadCodecs {
    let codecs = PayloadCodecs::default();
    let key = DataKey::from_bytes(&[byte; 32]).unwrap();
    AeadCodec::new("w1", &key)
        .unwrap()
        .register_with(&codecs)
        .unwrap();
    codecs
}

fn tea() -> Workspace {
    let mut workspace = Workspace::default();
    workspace.write("notes/tea.md", "green tea").unwrap();
    workspace
}

fn mount(head: &WorkspaceRef) -> WorkspaceMount {
    WorkspaceMount {
        scope: String::from(SCOPE),
        head: Some(head.clone()),
        generation: 0,
    }
}

/// The one snapshot file under `root`.
fn snapshot(root: &Path) -> PathBuf {
    let files: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .flat_map(|scope| std::fs::read_dir(scope.unwrap().path()).unwrap())
        .map(|file| file.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    files[0].clone()
}

/// Whether `file` is a codec envelope.
fn enveloped(file: &Path) -> bool {
    let value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    autumn_harvest::payload_codec::is_codec_envelope(&value)
}

async fn text(store: &WorkspaceStore, head: &WorkspaceRef) -> Result<String, AgentError> {
    let workspace = store.load(&mount(head)).await?;
    Ok(workspace.read_text("notes/tea.md").unwrap().to_owned())
}

#[tokio::test]
async fn a_new_snapshot_is_encrypted_with_a_key_and_plain_without_one() {
    for (codecs, sealed) in [(keyed(7), true), (PayloadCodecs::default(), false)] {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path().to_path_buf(), codecs);
        let head = store.save(SCOPE, 1, &tea()).await.unwrap();
        assert_eq!(enveloped(&snapshot(dir.path())), sealed);
        assert_eq!(text(&store, &head).await.unwrap(), "green tea");
        assert_eq!(enveloped(&snapshot(dir.path())), sealed, "a read keeps it");
    }
}

#[tokio::test]
async fn a_plain_snapshot_loads_and_is_encrypted_after_one_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let head = store(root.clone(), PayloadCodecs::default())
        .save(SCOPE, 1, &tea())
        .await
        .unwrap();
    let file = snapshot(dir.path());

    // A page of the owner reads it and changes no file.
    let page = reader(root.clone(), keyed(7));
    assert_eq!(text(&page, &head).await.unwrap(), "green tea");
    assert!(!enveloped(&file));

    let harness = store(root, keyed(7));
    assert_eq!(text(&harness, &head).await.unwrap(), "green tea");
    assert_eq!(snapshot(dir.path()), file, "the snapshot keeps its key");
    assert!(enveloped(&file));
    let sealed = std::fs::read(&file).unwrap();
    assert_eq!(text(&harness, &head).await.unwrap(), "green tea");
    assert_eq!(text(&page, &head).await.unwrap(), "green tea");
    assert_eq!(std::fs::read(&file).unwrap(), sealed, "one upgrade only");
}

#[tokio::test]
async fn a_changed_plain_snapshot_does_not_load() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let plain = store(root.clone(), PayloadCodecs::default());
    let head = plain.save(SCOPE, 1, &tea()).await.unwrap();
    let file = snapshot(dir.path());
    std::fs::write(&file, "\"e30=\"").unwrap();
    let error = text(&store(root.clone(), keyed(7)), &head)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("digest"), "{error}");
    std::fs::write(&file, "\"half a stri").unwrap();
    assert!(text(&store(root, keyed(7)), &head).await.is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"\"half a stri");
}

#[tokio::test]
async fn another_key_does_not_open_a_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let head = store(root.clone(), keyed(7))
        .save(SCOPE, 1, &tea())
        .await
        .unwrap();
    assert!(text(&store(root, keyed(8)), &head).await.is_err());
}

/// A folder that refuses each write, such as one on a full disk.
#[derive(Debug)]
struct Full(DirWorkspaceBlobs);

impl WorkspaceBlobs for Full {
    fn put<'a>(
        &'a self,
        _scope: &'a str,
        _digest: &'a str,
        _bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async {
            Err(AgentError::new(
                autumn_harvest_agent::ErrorKind::Unavailable,
                "the disk is full",
            ))
        })
    }

    fn get<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AgentError>> {
        self.0.get(scope, digest)
    }

    fn list<'a>(&'a self, scope: &'a str) -> BoxFuture<'a, Result<Vec<String>, AgentError>> {
        self.0.list(scope)
    }

    fn delete<'a>(
        &'a self,
        scope: &'a str,
        digest: &'a str,
    ) -> BoxFuture<'a, Result<bool, AgentError>> {
        self.0.delete(scope, digest)
    }
}

#[tokio::test]
async fn a_failed_upgrade_does_not_fail_the_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let head = store(root.clone(), PayloadCodecs::default())
        .save(SCOPE, 1, &tea())
        .await
        .unwrap();
    let codecs = keyed(7);
    let blobs = Upgrade {
        inner: Arc::new(Full(DirWorkspaceBlobs::new(root))),
        codecs: codecs.clone(),
        write_back: true,
    };
    let full = WorkspaceStore::new(Arc::new(blobs), codecs);
    assert_eq!(text(&full, &head).await.unwrap(), "green tea");
    assert!(!enveloped(&snapshot(dir.path())));
}

fn coffee() -> Workspace {
    let mut workspace = Workspace::default();
    workspace.write("notes/coffee.md", "black").unwrap();
    workspace
}

/// A page can read the state just before the op that deleted its snapshot
/// commits. The files are not lost, so the page shows them.
#[tokio::test]
async fn a_page_shows_the_new_head_when_the_old_one_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = reader(dir.path().to_path_buf(), PayloadCodecs::default());
    let old = store.save(SCOPE, 1, &tea()).await.unwrap();
    let new = store.save(SCOPE, 2, &coffee()).await.unwrap();
    store.retain(SCOPE, &new).await.unwrap();
    let shown = page(&store, SCOPE, Some(old)).await.unwrap();
    assert_eq!(shown.read_text("notes/coffee.md"), Some("black"));
}

/// The deletion runs file by file, so a page can find two newer snapshots.
/// It waits for the one that stays.
#[tokio::test]
async fn a_page_waits_for_the_end_of_the_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let store = reader(dir.path().to_path_buf(), PayloadCodecs::default());
    let old = store.save(SCOPE, 1, &tea()).await.unwrap();
    store.save(SCOPE, 2, &tea()).await.unwrap();
    let new = store.save(SCOPE, 2, &coffee()).await.unwrap();
    store.blobs().delete(SCOPE, &old.key()).await.unwrap();
    let (shown, deleted) = tokio::join!(page(&store, SCOPE, Some(old)), async {
        tokio::time::sleep(LOOK_PAUSE).await;
        store.retain(SCOPE, &new).await
    });
    assert_eq!(deleted.unwrap(), 1);
    let shown = shown.unwrap();
    assert_eq!(shown.read_text("notes/coffee.md"), Some("black"));
}

#[tokio::test]
async fn a_page_says_when_the_files_are_gone_and_when_they_are_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let store = reader(dir.path().to_path_buf(), PayloadCodecs::default());
    let head = store.save(SCOPE, 1, &tea()).await.unwrap();
    let file = snapshot(dir.path());
    std::fs::write(&file, b"\"{}\"").unwrap();
    let damaged = page(&store, SCOPE, Some(head.clone())).await.unwrap_err();
    assert_ne!(damaged.to_string(), GONE, "the snapshot is still there");
    std::fs::remove_file(&file).unwrap();
    let gone = page(&store, SCOPE, Some(head)).await.unwrap_err();
    assert_eq!(gone.to_string(), GONE);
    let empty = page(&store, SCOPE, None).await.unwrap();
    assert!(empty.files().is_empty());
}

#[test]
fn only_the_key_of_a_snapshot_has_a_generation_and_a_digest() {
    let digest = "a".repeat(64);
    let key = format!("{:016x}-{digest}", 7);
    assert_eq!(snapshot_key(&key), Some((7, digest.as_str())));
    for other in [
        String::from("0000000000000007-reset"),
        format!("{key}.tmp-{}", "0".repeat(32)),
        format!("7-{digest}"),
        format!("{}-{digest}", "g".repeat(16)),
        String::from("notes"),
    ] {
        assert_eq!(snapshot_key(&other), None, "{other}");
    }
}

#[cfg(feature = "research")]
fn of(text: &str) -> Workspace {
    let mut workspace = Workspace::default();
    workspace.write("notes/tea.md", text).unwrap();
    workspace
}

/// The tea note that a source run reads, through a reader of its own.
#[cfg(feature = "research")]
async fn newest_tea(newest: &Newest, root: &Path) -> Result<Option<String>, AgentError> {
    let store = reader(root.to_path_buf(), keyed(7));
    let workspace = newest.load(&store, SCOPE).await?;
    Ok(workspace.read_text("notes/tea.md").map(str::to_owned))
}

/// One op saves its files more than once, all in one generation. The last
/// save counts, also when it brings an earlier text back.
#[cfg(feature = "research")]
#[tokio::test]
async fn the_newest_files_are_the_last_that_the_engine_used() {
    let dir = tempfile::tempdir().unwrap();
    let newest = Arc::new(Newest::default());
    assert_eq!(newest_tea(&newest, dir.path()).await.unwrap(), None);
    let store = followed(dir.path().to_path_buf(), keyed(7), Arc::clone(&newest));
    let green = store.save(SCOPE, 1, &of("green")).await.unwrap();
    for text in ["black", "green", "white"] {
        store.save(SCOPE, 1, &of(text)).await.unwrap();
        let read = newest_tea(&newest, dir.path()).await.unwrap();
        assert_eq!(read.as_deref(), Some(text));
    }
    store.load(&mount(&green)).await.unwrap();
    let read = newest_tea(&newest, dir.path()).await.unwrap();
    assert_eq!(read.as_deref(), Some("green"));
}

/// After a start, nothing is noted. The one snapshot of the newest
/// generation is the head. Two of them give an error and no guess.
#[cfg(feature = "research")]
#[tokio::test]
async fn after_a_start_only_a_sure_snapshot_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path().to_path_buf(), keyed(7));
    store.save(SCOPE, 1, &of("old")).await.unwrap();
    store.save(SCOPE, 2, &of("new")).await.unwrap();
    let fresh = Newest::default();
    let read = newest_tea(&fresh, dir.path()).await.unwrap();
    assert_eq!(read.as_deref(), Some("new"));
    store.save(SCOPE, 2, &of("newer")).await.unwrap();
    let error = newest_tea(&fresh, dir.path()).await.unwrap_err();
    assert!(error.message().contains("lg restarted"), "{error}");
}

/// `lg new` clears the workspace, so the noted snapshot is gone.
#[cfg(feature = "research")]
#[tokio::test]
async fn a_cleared_workspace_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let newest = Arc::new(Newest::default());
    let store = followed(dir.path().to_path_buf(), keyed(7), Arc::clone(&newest));
    store.save(SCOPE, 1, &of("green")).await.unwrap();
    store.reset(SCOPE, 2).await.unwrap();
    assert_eq!(newest_tea(&newest, dir.path()).await.unwrap(), None);
}

/// Saves a workspace with the one file `path` in `root`.
async fn saved(root: &Path, generation: u64, path: &str) -> WorkspaceRef {
    let mut workspace = Workspace::default();
    workspace.write(path, b"tea".to_vec()).unwrap();
    store(root.to_path_buf(), PayloadCodecs::default())
        .save(SCOPE, generation, &workspace)
        .await
        .unwrap()
}

async fn keys_in(root: &Path) -> BTreeSet<String> {
    let blobs = DirWorkspaceBlobs::new(root.to_path_buf());
    blobs.list(SCOPE).await.unwrap().into_iter().collect()
}

/// A stop can cut an op that saved its files and did not commit yet. The op
/// resumes with the snapshot that its run recorded.
#[tokio::test]
async fn a_cut_op_finds_its_snapshots_in_the_folder_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let [own, shared] = ["one.db.workspace", "workspace"].map(|name| dir.path().join(name));
    let head = saved(&shared, 1, "a.md").await;
    let cut = saved(&shared, 2, "b.md").await;
    let foreign = saved(&shared, 3, "c.md").await;
    let ours = |_: &BTreeSet<String>| Ok(BTreeSet::from([cut.digest.clone()]));
    let known = Known {
        head: Some(&head),
        generation: 1,
    };
    let others = [shared.clone()];
    assert_eq!(bring(&own, &others, SCOPE, known, &ours).await.unwrap(), 2);
    let brought = BTreeSet::from([head.key(), cut.key()]);
    assert_eq!(keys_in(&own).await, brought);
    assert!(keys_in(&shared).await.contains(&foreign.key()));

    // The next start finds its head and copies nothing.
    let never = |_: &BTreeSet<String>| panic!("the head is there");
    assert_eq!(bring(&own, &others, SCOPE, known, &never).await.unwrap(), 0);
}

/// A stop can cut the copy itself. The head comes last, so the next start
/// sees that the copy is not complete.
#[tokio::test]
async fn a_copy_that_a_stop_cut_goes_on_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let [own, shared] = ["one.db.workspace", "workspace"].map(|name| dir.path().join(name));
    let head = saved(&shared, 1, "a.md").await;
    let first = saved(&shared, 2, "b.md").await;
    let second = saved(&shared, 3, "c.md").await;
    let known = Known {
        head: Some(&head),
        generation: 1,
    };
    let ours = |all: &BTreeSet<String>| Ok(all.clone());
    let others = [shared.clone()];

    // The bytes of the head do not read, so the copy stops there.
    let scope = DirWorkspaceBlobs::new(shared.clone());
    let bytes = scope.get(SCOPE, &head.key()).await.unwrap().unwrap();
    scope.delete(SCOPE, &head.key()).await.unwrap();
    let folder = std::fs::read_dir(&shared).unwrap().next().unwrap();
    let in_the_way = folder.unwrap().path().join(head.key());
    std::fs::create_dir(&in_the_way).unwrap();
    assert!(bring(&own, &others, SCOPE, known, &ours).await.is_err());
    assert!(!keys_in(&own).await.contains(&head.key()));

    // One of the newer ones is gone too, as after an earlier stop.
    let copy = DirWorkspaceBlobs::new(own.clone());
    copy.delete(SCOPE, &first.key()).await.unwrap();
    std::fs::remove_dir(&in_the_way).unwrap();
    scope.put(SCOPE, &head.key(), bytes).await.unwrap();
    assert_eq!(bring(&own, &others, SCOPE, known, &ours).await.unwrap(), 2);
    let all = BTreeSet::from([head.key(), first.key(), second.key()]);
    assert_eq!(keys_in(&own).await, all);
}

#[tokio::test]
async fn the_head_alone_needs_no_read_of_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let head = saved(dir.path(), 1, "a.md").await;
    let found = foreign(dir.path(), SCOPE, Some(&head), &|_| panic!("read the run")).await;
    assert_eq!(found.unwrap(), None);
}

#[tokio::test]
async fn only_the_exact_head_key_is_exempt() {
    let dir = tempfile::tempdir().unwrap();
    let head = saved(dir.path(), 3, "a.md").await;
    saved(dir.path(), 1, "b.md").await;
    let no_read = |_: &BTreeSet<String>| panic!("read the run");
    assert_eq!(
        foreign(dir.path(), SCOPE, Some(&head), &no_read)
            .await
            .unwrap(),
        Some(1)
    );
    let equal = saved(dir.path(), 2, "a.md").await;
    assert_eq!(equal.digest, head.digest);
    assert_eq!(
        foreign(dir.path(), SCOPE, Some(&head), &no_read)
            .await
            .unwrap(),
        Some(2)
    );
}

#[tokio::test]
async fn a_newer_snapshot_of_another_database_does_not_hide_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let head = saved(dir.path(), 1, "a.md").await;
    let newer = saved(dir.path(), 2, "b.md").await;
    let store = reader(dir.path().to_path_buf(), PayloadCodecs::default());
    let all = |digests: &BTreeSet<String>| Ok(digests.clone());
    let none = |_: &BTreeSet<String>| Ok(BTreeSet::new());
    let fails =
        |_: &BTreeSet<String>| Err(AgentError::new(autumn_harvest_agent::ErrorKind::Tool, "no"));
    assert_eq!(foreign(dir.path(), SCOPE, None, &all).await.unwrap(), None);
    assert_eq!(
        foreign(dir.path(), SCOPE, None, &none).await.unwrap(),
        Some(2)
    );

    assert!(!find(&store, SCOPE, &head, &none).await.unwrap().lost);
    store.blobs().delete(SCOPE, &head.key()).await.unwrap();
    assert!(!find(&store, SCOPE, &head, &all).await.unwrap().lost);
    let found = find(&store, SCOPE, &head, &none).await.unwrap();
    assert!(found.lost && found.others, "{found:?}");
    assert!(find(&store, SCOPE, &head, &fails).await.is_err());
    assert!(!find(&store, SCOPE, &newer, &none).await.unwrap().lost);
}

#[tokio::test]
async fn a_hold_stops_retention_after_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let head = saved(dir.path(), 1, "tea.md").await;
    let hold = Arc::new(Hold::default());
    let source = store(dir.path().to_owned(), PayloadCodecs::default());
    let guarded = holdable(&source, PayloadCodecs::default(), Arc::clone(&hold));
    hold.set(true);
    assert!(guarded.blobs().delete(SCOPE, &head.key()).await.is_err());
    source.load(&mount(&head)).await.unwrap();
    hold.set(false);
    assert!(guarded.blobs().delete(SCOPE, &head.key()).await.unwrap());
}

#[tokio::test]
async fn a_truncated_backup_does_not_count_as_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let aside = tempfile::tempdir().unwrap();
    saved(dir.path(), 1, "tea.md").await;
    let source = reader(dir.path().to_owned(), PayloadCodecs::default());
    let copy = || {
        copy_aside(
            &source,
            SCOPE,
            aside.path().to_owned(),
            PayloadCodecs::default(),
        )
    };
    assert_eq!(copy().await.unwrap(), 1);
    assert_eq!(copy().await.unwrap(), 0);
    std::fs::write(snapshot(aside.path()), "cut").unwrap();
    assert!(copy().await.is_err());
}
