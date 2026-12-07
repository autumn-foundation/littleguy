use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use san_mateo::store::{
    ConnectSessionRow, ConnectionRow, IntegrationRow, OAuthSessionRow, RecordWrite, Store,
    SyncCounts, SyncStateRow, SyncStatus,
};
use serde_json::json;
use uuid::Uuid;

use super::*;

const ENV: &str = "lg";

fn t(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap()
}

fn integration(key: &str) -> IntegrationRow {
    IntegrationRow {
        environment: ENV.to_owned(),
        unique_key: key.to_owned(),
        provider: "google".to_owned(),
        display_name: None,
        client_id: Some("client-1".to_owned()),
        client_secret: Some("sm1.k1.sealed-secret".to_owned()),
        scopes: vec!["mail".to_owned()],
        custom: BTreeMap::new(),
        webhook_secret: None,
        allow_unverified_webhooks: false,
        created_at: t(0),
        updated_at: t(0),
    }
}

fn connection(key: &str, id: &str) -> ConnectionRow {
    ConnectionRow {
        id: Uuid::new_v4(),
        environment: ENV.to_owned(),
        provider_config_key: key.to_owned(),
        connection_id: id.to_owned(),
        provider: "google".to_owned(),
        credentials: format!("sm1.k1.sealed-{id}"),
        credentials_expires_at: Some(t(3_600)),
        connection_config: json!({}),
        metadata: json!({}),
        tags: BTreeMap::new(),
        end_user: None,
        webhook_url_override: None,
        created_at: t(0),
        updated_at: t(0),
        last_fetched_at: None,
        last_refresh_success: None,
        last_refresh_failure: None,
        refresh_attempts: 0,
        refresh_exhausted: false,
        version: 0,
    }
}

fn sync_state(conn: Uuid) -> SyncStateRow {
    SyncStateRow {
        connection: conn,
        sync_name: "mail".into(),
        status: SyncStatus::Success,
        frequency_ms: 60_000,
        paused: false,
        last_started_at: None,
        last_finished_at: None,
        last_success_at: None,
        last_error: None,
        last_counts: SyncCounts::default(),
        frequency_override_ms: None,
        checkpoint: None,
    }
}

fn connect_session() -> ConnectSessionRow {
    ConnectSessionRow {
        id: Uuid::new_v4(),
        environment: ENV.to_owned(),
        token_hash: String::from("token-hash"),
        end_user: None,
        organization: None,
        allowed_integrations: vec![String::from("google")],
        integrations_config_defaults: BTreeMap::new(),
        tags: BTreeMap::new(),
        webhook_url_override: None,
        reconnect: None,
        created_at: Utc::now(),
        expires_at: Utc::now() + chrono::Duration::minutes(30),
    }
}

fn oauth_session() -> OAuthSessionRow {
    OAuthSessionRow {
        state_hash: String::from("state-hash"),
        environment: ENV.to_owned(),
        provider_config_key: String::from("google"),
        connection_id: String::from("c-2"),
        connect_session_id: None,
        code_verifier: Some(String::from("sm1.k1.sealed-verifier")),
        connection_config: json!({}),
        redirect_uri: String::from("http://127.0.0.1:3003/oauth/callback"),
        created_at: Utc::now(),
        expires_at: Utc::now() + chrono::Duration::minutes(30),
    }
}

/// A tenant file in WAL mode, and the connection of its keeper. The keeper
/// stands for the replicator: it holds the file open with the checkpoint
/// off.
fn tenant(dir: &Path) -> (PathBuf, Connection) {
    let path = dir.join("mark.db");
    crate::SqliteStores::create_shared(&path).unwrap();
    let keeper = Connection::open(&path).unwrap();
    keeper.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    (path, keeper)
}

async fn shared(path: &Path) -> SanMateoStore {
    let store = SanMateoStore::open_shared(path).unwrap();
    store.migrate().await.unwrap();
    store
}

async fn held(path: &Path) -> SanMateoStore {
    let store = SanMateoStore::open(path).unwrap();
    store.migrate().await.unwrap();
    store
}

/// An old `san-mateo.db` with one row in each table that moves, and a
/// lease that does not.
async fn old_file(dir: &Path) -> (PathBuf, Uuid) {
    let path = dir.join("san-mateo.db");
    let old = held(&path).await;
    old.insert_integration(integration("google")).await.unwrap();
    let id = old
        .upsert_connection(connection("google", "c-1"))
        .await
        .unwrap()
        .row
        .id;
    let ext = String::from("m-1");
    let write = RecordWrite {
        id: san_mateo::records::record_id(id, "mail", &ext),
        external_id: ext,
        data: String::from("sm1.k1.sealed-record"),
        data_hash: String::from("h1"),
    };
    old.upsert_records(id, "mail", vec![write], t(10))
        .await
        .unwrap();
    old.put_sync_state(sync_state(id)).await.unwrap();
    old.insert_connect_session(connect_session()).await.unwrap();
    old.insert_oauth_session(oauth_session()).await.unwrap();
    assert!(
        old.try_lease("refresh", "old", Utc::now(), 60_000)
            .await
            .unwrap()
    );
    (path, id)
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn the_store_is_send_and_sync() {
    const fn check<T: Send + Sync + 'static>() {}
    check::<SanMateoStore>();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_store_passes_the_conformance_suite() {
    let dir = tempfile::tempdir().unwrap();
    let store = held(&dir.path().join("san-mateo.db")).await;
    san_mateo::store::conformance::run_all(|| {
        let store = store.clone();
        async move { Arc::new(store.sqlite()) as Arc<dyn Store> }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_store_passes_the_conformance_suite() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _keeper) = tenant(dir.path());
    let store = shared(&path).await;
    san_mateo::store::conformance::run_all(|| {
        let store = store.clone();
        async move { Arc::new(store.sqlite()) as Arc<dyn Store> }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_store_leaves_the_checkpoint_to_the_keeper() {
    let dir = tempfile::tempdir().unwrap();
    let (path, keeper) = tenant(dir.path());
    let store = shared(&path).await;
    store
        .insert_integration(integration("google"))
        .await
        .unwrap();
    // Enough writes to pass the default checkpoint of 1000 pages. Each
    // row fills more than two pages, so 400 writes are enough.
    let big = "x".repeat(10_000);
    for n in 0..400 {
        let mut row = connection("google", &format!("c-{n}"));
        row.metadata = json!({ "note": big });
        store.upsert_connection(row).await.unwrap();
    }
    // Each call closed its own connection, and none checkpointed.
    let frames: i64 = keeper
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| row.get(1))
        .unwrap();
    assert!(
        frames > 1_000,
        "the WAL lost frames to a checkpoint: {frames}"
    );
    assert_eq!(count(&keeper, "sm_connections"), 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_store_turns_on_the_foreign_keys() {
    let dir = tempfile::tempdir().unwrap();
    let (path, keeper) = tenant(dir.path());
    let store = shared(&path).await;
    store
        .insert_integration(integration("google"))
        .await
        .unwrap();
    let id = store
        .upsert_connection(connection("google", "c-1"))
        .await
        .unwrap()
        .row
        .id;
    store.put_sync_state(sync_state(id)).await.unwrap();
    // A raw delete of the parent row cascades only with the keys on.
    store
        .run(move |c| c.execute("DELETE FROM sm_connections WHERE id = ?1", [id.to_string()]))
        .await
        .unwrap();
    assert_eq!(count(&keeper, "sm_sync_states"), 0);
}

#[test]
fn a_shared_store_does_not_create_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none.db");
    assert!(SanMateoStore::open_shared(&missing).is_err());
    assert!(!missing.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_move_names_each_table_of_the_schema() {
    // A new table of San Mateo fails this test, so an upgrade names it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("san-mateo.db");
    drop(held(&path).await);
    let conn = Connection::open(&path).unwrap();
    let mut found: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'sm\\_%' ESCAPE '\\'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    found.sort();
    let mut named: Vec<String> = TABLES
        .iter()
        .chain(NOT_MOVED.iter())
        .map(|table| (*table).to_owned())
        .collect();
    named.sort();
    assert_eq!(found, named);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rows_of_an_old_file_move_once_with_their_seals() {
    let dir = tempfile::tempdir().unwrap();
    let (old, id) = old_file(dir.path()).await;
    let (path, keeper) = tenant(dir.path());
    let store = shared(&path).await;
    assert!(store.import(&old).await.unwrap(), "the first move copies");
    assert!(store.holds(&old).await.unwrap());
    let moved = store
        .get_connection(ENV, "google", "c-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.id, id);
    assert_eq!(moved.credentials, "sm1.k1.sealed-c-1", "the seal stays");
    let integration = store.get_integration(ENV, "google").await.unwrap().unwrap();
    assert_eq!(
        integration.client_secret.as_deref(),
        Some("sm1.k1.sealed-secret")
    );
    assert_eq!(store.list_sync_states(id).await.unwrap().len(), 1);
    assert_eq!(count(&keeper, "sm_records"), 1);
    assert_eq!(count(&keeper, "sm_connect_sessions"), 1);
    assert!(
        store
            .get_connect_session("token-hash")
            .await
            .unwrap()
            .is_some()
    );
    let session = store
        .take_oauth_session("state-hash")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        session.code_verifier.as_deref(),
        Some("sm1.k1.sealed-verifier")
    );
    // The lease of the old process stays behind.
    assert_eq!(count(&keeper, "sm_leases"), 0);
    assert!(
        store
            .try_lease("refresh", "new", Utc::now(), 60_000)
            .await
            .unwrap()
    );
    // A second move finds rows, and copies nothing.
    assert!(!store.import(&old).await.unwrap());
    assert_eq!(count(&keeper, "sm_connections"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tenant_with_its_own_rows_takes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (old, _) = old_file(dir.path()).await;
    let (path, keeper) = tenant(dir.path());
    let store = shared(&path).await;
    store
        .insert_integration(integration("other"))
        .await
        .unwrap();
    assert!(!store.import(&old).await.unwrap());
    assert!(!store.holds(&old).await.unwrap());
    assert_eq!(count(&keeper, "sm_connections"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_file_that_does_not_read_moves_no_row() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("san-mateo.db");
    std::fs::write(
        &old,
        "not a database, but long enough to fail the header check",
    )
    .unwrap();
    let (path, keeper) = tenant(dir.path());
    let store = shared(&path).await;
    assert!(store.import(&old).await.is_err());
    assert!(store.holds(&old).await.is_err());
    assert_eq!(count(&keeper, "sm_integrations"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_file_without_tables_gets_them_first() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("san-mateo.db");
    drop(Connection::open(&old).unwrap());
    let (path, _keeper) = tenant(dir.path());
    let store = shared(&path).await;
    assert!(store.import(&old).await.unwrap());
    assert!(store.holds(&old).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn holds_only_reads_the_old_file() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("san-mateo.db");
    drop(Connection::open(&old).unwrap());
    let before = std::fs::read(&old).unwrap();
    let (path, _keeper) = tenant(dir.path());
    let store = shared(&path).await;
    // A file without the tables is no match, and stays as it was.
    assert!(store.holds(&old).await.is_err());
    assert_eq!(std::fs::read(&old).unwrap(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_oauth_statement_reaches_the_sql_profile() {
    let dir = tempfile::tempdir().unwrap();
    let store = held(&dir.path().join("san-mateo.db")).await;
    store
        .insert_integration(integration("gmail"))
        .await
        .unwrap();
    let found = crate::sql_profile::global()
        .snapshot()
        .statements
        .into_iter()
        .any(|stat| {
            stat.db == crate::sql_profile::DbName::OAuth && stat.sql.contains("sm_integrations")
        });
    assert!(found, "the profile has no statement of the OAuth store");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_of_the_last_release_migrates_in_place() {
    // An old file has the tables of 0.2.0. The new store adds the columns
    // and tables of 0.3.0, and keeps the rows.
    let dir = tempfile::tempdir().unwrap();
    let (old, id) = old_file(dir.path()).await;
    let conn = Connection::open(&old).unwrap();
    conn.execute_batch(
        "DELETE FROM sm_schema_migrations WHERE version NOT LIKE '20261106200622%'; \
         DROP TABLE sm_api_keys; DROP TABLE sm_environment_states; \
         DROP TABLE sm_grant_calls; DROP TABLE sm_grants; \
         ALTER TABLE sm_records DROP COLUMN pruned_at; \
         ALTER TABLE sm_integrations DROP COLUMN webhook_secret; \
         ALTER TABLE sm_integrations DROP COLUMN allow_unverified_webhooks;",
    )
    .unwrap();
    drop(conn);
    let store = SanMateoStore::open(&old).unwrap();
    let applied = store.migrate().await.unwrap();
    assert_eq!(applied.len(), 4, "{applied:?}");
    let moved = store
        .get_connection(ENV, "google", "c-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.id, id);
    assert_eq!(store.migrate().await.unwrap(), Vec::<&str>::new());
}
