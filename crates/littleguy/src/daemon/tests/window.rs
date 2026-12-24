//! A smaller `window` reaches the next model call after a reload, end to
//! end on the daemon (issue #486).

use super::*;

/// The most messages of one request that [`Tight`] takes at first.
const ALL: usize = usize::MAX;

/// Counts the messages of the conversation in each call, with no system
/// message and no plan block. It refuses a call of more than `most`.
#[derive(Debug)]
struct Tight {
    sent: std::sync::Mutex<Vec<usize>>,
    most: std::sync::atomic::AtomicUsize,
}

impl Tight {
    /// The count of the last call.
    fn last(&self) -> usize {
        *self.sent.lock().unwrap().last().unwrap()
    }
}

impl AgentModel for Tight {
    fn chat<'a>(
        &'a self,
        request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        use autumn_harvest_agent::{
            AgentError, ChatResponse, ChatRole, ContentPart, ErrorKind, StopReason, TokenUsage,
        };
        let count = littleguy_core::op_plan::before_tail(&request.messages)
            .iter()
            .filter(|message| message.role != ChatRole::System)
            .count();
        self.sent.lock().unwrap().push(count);
        let most = self.most.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if count > most {
                return Err(AgentError::new(
                    ErrorKind::Budget,
                    "window_full: the context length is exceeded",
                ));
            }
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("ok"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

/// Chats six times at `window = 40`, then shrinks the window to 2 while the
/// model refuses the whole conversation. `extra` is more of the config.
async fn shrinks(extra: &str) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, format!("owner = \"mark\"\nwindow = 40\n{extra}")).unwrap();
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Tight {
        sent: std::sync::Mutex::default(),
        most: ALL.into(),
    });
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    for n in 0..6 {
        daemon
            .handle_request(UID, request(&format!("t-{n}"), &format!("message {n}")))
            .await;
    }
    assert_eq!(model.last(), 11, "five exchanges and the sixth message");

    model.most.store(5, std::sync::atomic::Ordering::SeqCst);
    std::fs::write(&file, format!("owner = \"mark\"\nwindow = 2\n{extra}")).unwrap();
    let Response::Reloaded { applied, .. } = daemon.handle_request(UID, Request::Reload).await
    else {
        panic!("no reload");
    };
    assert_eq!(applied, ["window"]);

    // The next call holds the last exchange and the new message.
    for n in 0..3 {
        let answer = daemon
            .handle_request(UID, request(&format!("after-{n}"), &format!("after {n}")))
            .await;
        assert_eq!(model.last(), 3, "call {n} after the reload");
        assert_eq!(reply_text(&answer), "ok");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_window_reaches_the_next_call_after_a_reload() {
    Box::pin(shrinks("")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_window_reaches_the_next_call_with_the_steady_head_off() {
    Box::pin(shrinks("steady_window = false")).await;
}
