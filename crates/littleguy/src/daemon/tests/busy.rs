//! A drive that meets a busy runtime file runs again (ADR
//! `a-busy-runtime-drives-again`). On a Sprite the replicator can hold the
//! write lock past the 5 s wait of the engine. The op then must not lose its
//! answer.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ContentPart, StopReason, TokenUsage,
};

use super::*;

/// Longer than the 5 s busy wait of the engine.
const HOLD: Duration = Duration::from_secs(6);

/// The answer of the model.
const ANSWER: &str = "Done, after the lock.";

/// A model that takes the write lock of the runtime file on its first
/// call, and holds it for [`HOLD`] on a thread of its own. The write of the
/// engine after the call then meets a busy file.
#[derive(Debug)]
struct LockingModel {
    db: std::path::PathBuf,
    calls: AtomicU64,
}

impl LockingModel {
    /// Takes the write lock of the file, and returns once it holds it.
    fn hold_the_lock(&self) -> Result<(), String> {
        let db = self.db.clone();
        let (taken, took) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let taken_lock = || -> rusqlite::Result<rusqlite::Connection> {
                let conn = rusqlite::Connection::open(&db)?;
                conn.busy_timeout(Duration::ZERO)?;
                conn.execute_batch("BEGIN IMMEDIATE")?;
                Ok(conn)
            };
            match taken_lock() {
                Ok(conn) => {
                    let _ = taken.send(Ok(()));
                    std::thread::sleep(HOLD);
                    let _ = conn.execute_batch("COMMIT");
                }
                Err(error) => {
                    let _ = taken.send(Err(error.to_string()));
                }
            }
        });
        took.recv_timeout(Duration::from_secs(5))
            .map_err(|error| error.to_string())?
    }
}

impl AgentModel for LockingModel {
    fn chat<'a>(
        &'a self,
        _request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.hold_the_lock().map_err(|error| {
                    AgentError::new(
                        autumn_harvest_agent::ErrorKind::Tool,
                        format!("the test did not take the lock: {error}"),
                    )
                })?;
            }
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from(ANSWER))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drive_that_meets_a_busy_file_runs_again_and_answers() {
    // The web test of the SQL page resets the profile that this test reads.
    let _profile = crate::SQL_PROFILE_TESTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let model = Arc::new(LockingModel {
        db: db.clone(),
        calls: AtomicU64::new(0),
    });
    let mut daemon = Daemon::open(
        &db,
        &config(),
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    // The profile is one for the process. Other tests reset its slow list
    // and fill it, so the test reads the count of busy drives.
    let profile = littleguy_stores::sql_profile::global();
    let busy_before = profile.busy_drives();
    let response = daemon
        .handle_request(UID, request("busy-1", "open the PR"))
        .await;
    // The message names no field of the response, so no value of it reaches
    // the test log.
    let Response::Reply { text, .. } = response else {
        panic!("a busy file lost the answer: the response is not a reply");
    };
    assert_eq!(text, ANSWER);
    // The failed write rolled back, so the drive called the model again.
    assert!(model.calls.load(Ordering::SeqCst) >= 1);
    // The profile noted the busy drive.
    assert!(
        profile.busy_drives() > busy_before,
        "the profile noted no busy drive"
    );
}
