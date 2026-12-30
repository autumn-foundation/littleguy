//! Builds from the backups of real memory stores.

use std::time::Duration;

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore as _};
use autumn_plugin_aletheiadb::aletheiadb::AletheiaDB;
use littleguy_core::embed::HashingEmbedder;
use littleguy_stores::aletheia::AletheiaStores;

use super::*;
use crate::fetch::tests::{serve, source, tls};
use crate::warehouse::View;

/// The bytes of a backup of a memory that holds `entries`.
pub async fn backup(entries: &[&str]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("memory.aletheia");
    {
        let store = AletheiaStores::open(&data, Arc::new(HashingEmbedder::new(32)), 0)
            .await
            .unwrap();
        for (n, entry) in entries.iter().enumerate() {
            let op = MemoryOp::Add {
                block: String::from("memory"),
                text: (*entry).to_owned(),
            };
            store
                .apply(
                    &MemoryScope::new("agent:x"),
                    op,
                    &EditKey::new(format!("k{n}")),
                )
                .await
                .unwrap();
        }
    }
    let path = dir.path().join("snapshot.backup");
    AletheiaDB::open(&data).unwrap().backup(&path).unwrap();
    std::fs::read(&path).unwrap()
}

/// The source of a served backup of `entries`.
pub async fn served(agent: &str, entries: &[&str]) -> Source {
    let bytes = backup(entries).await;
    let url = serve("200 OK", bytes.clone()).await;
    source(agent, url, &bytes)
}

pub fn key(name: &str) -> AgentKey {
    AgentKey::try_from(name.to_owned()).unwrap()
}

pub fn open(dir: &Path) -> Brain {
    tls();
    Brain::open(dir, Path::new("/no/socket")).unwrap()
}

/// Waits for the running build.
pub async fn built(brain: &Brain) -> Status {
    for _ in 0..3_000 {
        let status = brain.status();
        if !status.building {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the build did not end");
}

async fn build(brain: &Brain, sources: Vec<Source>, keep: &[&str]) -> Status {
    let keep = keep.iter().map(|name| key(name)).collect();
    assert!(brain.start(BuildRequest { sources, keep }));
    built(brain).await
}

async fn all(brain: &Brain, agents: &[&str]) -> Vec<String> {
    let query = Query {
        agents: agents.iter().map(|name| key(name)).collect(),
        evicted: Vec::new(),
        view: View::Search(String::new()),
        limit: None,
        offset: 0,
    };
    let mut texts: Vec<String> = brain
        .query(query)
        .await
        .unwrap()
        .groups
        .into_iter()
        .flat_map(|group| group.facts)
        .map(|fact| fact.text)
        .collect();
    texts.sort();
    texts
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_reads_each_backup_and_clears_it_from_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    let sources = vec![
        served("a", &["mark | lives in | Rome", "x | is | y [outside]"]).await,
        served("b", &["mark | lives in | Paris"]).await,
    ];
    let status = build(&brain, sources, &["a", "b"]).await;
    assert_eq!((status.done, status.total), (2, 2));
    assert!(status.finished_ms.is_some());
    let a = &status.agents[&key("a")];
    assert_eq!((a.facts, a.left_out, &a.error), (1, 1, &None));
    assert_eq!(
        all(&brain, &["a", "b"]).await,
        ["mark | lives in | Paris", "mark | lives in | Rome"]
    );
    assert_eq!(
        std::fs::read_dir(dir.path().join("tmp")).unwrap().count(),
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_backup_keeps_the_old_facts_and_the_others_build() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    build(&brain, vec![served("a", &["tea is good"]).await], &["a"]).await;
    let bad = source("a", serve("200 OK", b"junk".to_vec()).await, b"junk");
    let status = build(
        &brain,
        vec![bad, served("b", &["jazz is good"]).await],
        &["a", "b"],
    )
    .await;
    let a = &status.agents[&key("a")];
    assert!(a.error.as_deref().unwrap().contains("did not restore"));
    assert_eq!(a.facts, 1);
    assert_eq!(
        all(&brain, &["a", "b"]).await,
        ["jazz is good", "tea is good"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_backup_is_not_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    let first = served("a", &["tea is good"]).await;
    build(&brain, vec![first.clone()], &["a"]).await;
    // Nothing answers at this link, so a second download would fail.
    let again = Source {
        url: String::from("http://127.0.0.1:1/gone"),
        shipped_ms: 9,
        ..first
    };
    let status = build(&brain, vec![again], &["a"]).await;
    let a = &status.agents[&key("a")];
    assert_eq!((a.shipped_ms, &a.error), (9, &None));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assistant_outside_keep_leaves_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    let sources = vec![
        served("a", &["tea is good"]).await,
        served("b", &["jazz is good"]).await,
    ];
    build(&brain, sources, &["a", "b"]).await;
    let status = build(&brain, Vec::new(), &["b"]).await;
    assert!(!status.agents.contains_key(&key("a")));
    assert_eq!(
        std::fs::read_dir(dir.path().join("facts")).unwrap().count(),
        1
    );
    assert_eq!(all(&brain, &["a", "b"]).await, ["jazz is good"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_build_runs_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    let request = BuildRequest {
        sources: vec![served("a", &["tea is good"]).await],
        keep: vec![key("a")],
    };
    assert!(brain.start(request.clone()));
    assert!(!brain.start(request));
    built(&brain).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_that_stopped_the_process_is_named_and_goes_last() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    // The process dies in the middle of the read of `a`.
    brain.0.note(|book| book.reading = Some(key("a"))).unwrap();
    std::fs::write(dir.path().join("tmp/snapshot.backup"), b"private").unwrap();
    drop(brain);
    let brain = open(dir.path());
    let status = brain.status();
    assert_eq!(status.agents[&key("a")].error.as_deref(), Some(DIED));
    assert_eq!(
        std::fs::read_dir(dir.path().join("tmp")).unwrap().count(),
        0
    );
    let sources = vec![
        served("a", &["tea is good"]).await,
        served("b", &["jazz is good"]).await,
    ];
    let status = build(&brain, sources, &["a", "b"]).await;
    assert!(status.agents.values().all(|build| build.error.is_none()));
}

#[test]
fn a_damaged_book_starts_new() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("book.json"), b"{").unwrap();
    assert!(open(dir.path()).status().agents.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_hangs_ends_alone_and_the_others_build() {
    tls();
    let dir = tempfile::tempdir().unwrap();
    // The read of `b` is real, and a busy runner can need seconds for it.
    let limits = Limits {
        read: Duration::from_secs(8),
        reader: |path| {
            let facts = (Limits::default().reader)(path);
            if path.file_name().is_some_and(|name| name == "a.backup") {
                std::thread::sleep(Duration::from_secs(12));
            }
            facts
        },
        ..Limits::default()
    };
    let brain = Brain::open_with(dir.path(), Path::new("/no/socket"), limits).unwrap();
    let request = BuildRequest {
        sources: vec![
            served("a", &["tea is good"]).await,
            served("b", &["jazz is good"]).await,
        ],
        keep: vec![key("a"), key("b")],
    };
    assert!(brain.start(request.clone()));
    let mut seen = None;
    while seen.is_none() {
        seen = brain
            .status()
            .reading
            .filter(|reading| reading.step == Step::Read);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(seen.unwrap().agent, key("a"));
    tokio::time::timeout(Duration::from_secs(20), brain.wedged())
        .await
        .unwrap();
    let status = brain.status();
    assert!(status.finished_ms.is_some());
    assert_eq!((status.done, &status.reading), (2, &None));
    let error = status.agents[&key("a")].error.as_deref().unwrap();
    assert!(error.contains("took more than"), "{error}");
    assert_eq!(status.agents[&key("b")].error, None);
    assert_eq!(all(&brain, &["b"]).await, ["jazz is good"]);
    // The process ends now, so no build may start.
    assert!(!brain.start(request));
    // The late read ends, and its facts stay out of the warehouse.
    let staged = dir.path().join("facts");
    let late = || {
        std::fs::read_dir(&staged).unwrap().any(|entry| {
            let name = entry.unwrap().file_name();
            name.to_string_lossy().starts_with("a.")
        })
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        while !late() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!brain.0.warehouse.holds(&key("a")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_hangs_ends_alone() {
    tls();
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits {
        download: Duration::from_millis(300),
        ..Limits::default()
    };
    let brain = Brain::open_with(dir.path(), Path::new("/no/socket"), limits).unwrap();
    // This port takes the call and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/x", silent.local_addr().unwrap());
    let status = build(&brain, vec![source("a", url, b"m")], &["a"]).await;
    let error = status.agents[&key("a")].error.as_deref().unwrap();
    assert!(error.contains("the download took more than"), "{error}");
}
