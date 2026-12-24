//! A fake chat relay of zerg for tests (ADR `chat-through-zerg`).
//!
//! It records each send and each DM open, and checks the bearer token. A
//! DM channel of the user `U` is `dm-U`.

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use super::{read_request, write_json};

/// The bearer token that the fake relay takes.
pub const RELAY_TOKEN: &str = "relay-token-for-tests-0123456789abcdef";

/// One message that lg sent through the relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relayed {
    /// `discord` or `slack`.
    pub service: String,
    /// The channel it went to.
    pub channel: String,
    /// Its text.
    pub text: String,
    /// The custom id of each button under it.
    pub buttons: Vec<String>,
}

#[derive(Debug, Default)]
struct State {
    sent: Vec<Relayed>,
    refused: usize,
    released: usize,
    down: bool,
    /// The sends that still work before the relay goes down.
    down_after: Option<usize>,
}

/// A running fake relay.
#[derive(Clone)]
pub struct FakeRelay {
    /// The base URL, for `RelayApi::new` and `[chat_relay] url`.
    pub url: String,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
}

impl std::fmt::Debug for FakeRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeRelay")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeRelay {
    /// Starts the relay on a loopback port.
    ///
    /// # Errors
    ///
    /// Returns an error when the listener does not bind.
    pub async fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let fake = Self {
            url: format!("http://{}/chat/v1", listener.local_addr()?),
            state: Arc::new(Mutex::new(State::default())),
            changed: Arc::new(Notify::new()),
        };
        let serving = fake.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let fake = serving.clone();
                tokio::spawn(async move {
                    let _ = fake.answer(socket).await;
                });
            }
        });
        Ok(fake)
    }

    /// Each message sent so far.
    #[must_use]
    pub fn sent(&self) -> Vec<Relayed> {
        lock(&self.state).sent.clone()
    }

    /// How many calls the relay refused for a wrong token.
    #[must_use]
    pub fn refused(&self) -> usize {
        lock(&self.state).refused
    }

    /// How many times lg said that held messages may come again.
    #[must_use]
    pub fn released(&self) -> usize {
        lock(&self.state).released
    }

    /// Waits until lg said `count` times that held messages may come.
    pub async fn wait_for_released(&self, count: usize) {
        loop {
            let notified = self.changed.notified();
            if self.released() >= count {
                return;
            }
            notified.await;
        }
    }

    /// Makes each send fail with 503, or work again.
    pub fn set_down(&self, down: bool) {
        lock(&self.state).down = down;
    }

    /// Takes the next `good` sends, then fails each send with 503 until
    /// [`Self::set_down`] says otherwise.
    pub fn go_down_after(&self, good: usize) {
        lock(&self.state).down_after = Some(good);
    }

    /// Waits until at least `count` messages went out.
    pub async fn wait_for_sent(&self, count: usize) -> Vec<Relayed> {
        loop {
            let notified = self.changed.notified();
            let sent = self.sent();
            if sent.len() >= count {
                return sent;
            }
            notified.await;
        }
    }

    async fn answer(&self, mut socket: TcpStream) -> std::io::Result<()> {
        let Some((head, body)) = read_request(&mut socket).await? else {
            return Ok(());
        };
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let target = head
            .lines()
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .unwrap_or_default()
            .to_owned();
        let bearer = format!("authorization: bearer {}", RELAY_TOKEN.to_ascii_lowercase());
        let authorized = head.lines().any(|l| l.to_ascii_lowercase() == bearer);
        if !authorized {
            lock(&self.state).refused += 1;
            return write_json(&mut socket, 401, &json!({"error": "unauthorized"}), "").await;
        }
        if lock(&self.state).down {
            return write_json(&mut socket, 503, &json!({"error": "down"}), "").await;
        }
        let service = body["service"].as_str().unwrap_or_default().to_owned();
        let (status, reply) = if target.ends_with("/send") {
            let buttons = body["buttons"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|b| b["custom_id"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let mut state = lock(&self.state);
            if let Some(good) = state.down_after {
                state.down_after = good.checked_sub(1).filter(|left| *left > 0);
                state.down = state.down_after.is_none();
            }
            state.sent.push(Relayed {
                service,
                channel: body["channel"].as_str().unwrap_or_default().to_owned(),
                text: body["text"].as_str().unwrap_or_default().to_owned(),
                buttons,
            });
            drop(state);
            self.changed.notify_waiters();
            (200, json!({}))
        } else if target.ends_with("/release") {
            lock(&self.state).released += 1;
            self.changed.notify_waiters();
            (200, json!({}))
        } else if target.ends_with("/dm") {
            let user = body["user"].as_str().unwrap_or_default();
            (200, json!({"channel": format!("dm-{user}")}))
        } else {
            (404, json!({"error": "not found"}))
        };
        write_json(&mut socket, status, &reply, "").await
    }
}
