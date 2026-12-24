//! The chat relay of zerg: Discord and Slack through a control plane
//! (ADR `chat-through-zerg`). Feature `relay`.
//!
//! zerg holds the one Slack app and the one Discord bot of a fleet. It
//! brings each message in through a hook of `lg serve`. [`RelayApi`] is the
//! way out: each reply, notice and brief goes to zerg, and zerg posts it.
//!
//! lg sends the whole text. zerg splits it and escapes it for its service.

use serde_json::{Value, json};

use crate::chat::{Button, ButtonStyle, ChannelError, Service, http_client};

/// The client of the chat relay. Its `Debug` form leaves the token out.
#[derive(Clone)]
pub struct RelayApi {
    base: String,
    bearer: String,
    client: Result<reqwest::Client, ChannelError>,
}

impl std::fmt::Debug for RelayApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayApi")
            .field("base", &self.base)
            .field("bearer", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// The wire name of a button style.
const fn style_name(style: ButtonStyle) -> &'static str {
    match style {
        ButtonStyle::Success => "success",
        ButtonStyle::Danger => "danger",
        ButtonStyle::Secondary => "secondary",
    }
}

/// The JSON of `buttons`, as the relay takes them.
fn buttons_json(buttons: &[Button]) -> Value {
    Value::Array(
        buttons
            .iter()
            .map(|button| {
                json!({
                    "custom_id": button.custom_id,
                    "label": button.label,
                    "style": style_name(button.style),
                })
            })
            .collect(),
    )
}

impl RelayApi {
    /// A client of the relay at `base`, with `bearer` as its token.
    #[must_use]
    pub fn new(base: impl Into<String>, bearer: impl Into<String>) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_owned(),
            bearer: bearer.into(),
            client: http_client(),
        }
    }

    /// Sends `text` to `channel` on `service`, with `buttons` under it.
    ///
    /// # Errors
    ///
    /// Returns an error when the relay does not answer 2xx.
    pub async fn send_with_buttons(
        &self,
        service: Service,
        channel: &str,
        text: &str,
        buttons: &[Button],
    ) -> Result<(), ChannelError> {
        let body = json!({
            "service": service.name(),
            "channel": channel,
            "text": text,
            "buttons": buttons_json(buttons),
        });
        self.call("send", &body).await.map(drop)
    }

    /// The direct message channel of the user `user` on `service`.
    ///
    /// # Errors
    ///
    /// Returns an error when the relay fails, or its answer has no channel.
    pub async fn open_dm(&self, service: Service, user: &str) -> Result<String, ChannelError> {
        let body = json!({"service": service.name(), "user": user});
        let answer = self.call("dm", &body).await?;
        answer["channel"]
            .as_str()
            .filter(|channel| !channel.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| ChannelError::Decode(String::from("the relay named no channel")))
    }

    /// Tells the relay that no request waits any more, so the messages that
    /// lg held may come again now.
    ///
    /// # Errors
    ///
    /// Returns an error when the relay does not answer 2xx.
    pub async fn release(&self) -> Result<(), ChannelError> {
        self.call("release", &json!({})).await.map(drop)
    }

    /// One JSON call to `<base>/<path>` with the bearer token.
    async fn call(&self, path: &str, body: &Value) -> Result<Value, ChannelError> {
        let response = self
            .client
            .as_ref()
            .map_err(Clone::clone)?
            .post(format!("{}/{path}", self.base))
            .bearer_auth(&self.bearer)
            .json(body)
            .send()
            .await
            .map_err(|e| ChannelError::Transport(e.without_url().to_string()))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|e| ChannelError::Transport(e.without_url().to_string()))?;
        if !(200..300).contains(&status) {
            return Err(ChannelError::Http {
                status,
                body: text.chars().take(300).collect(),
            });
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| ChannelError::Decode(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_stays_out_of_debug_output() {
        let api = RelayApi::new("https://zerg.example/chat/v1/", "secret-token");
        let shown = format!("{api:?}");
        assert!(!shown.contains("secret-token"), "{shown}");
        assert!(shown.contains("https://zerg.example/chat/v1\""), "{shown}");
    }

    #[test]
    fn a_button_has_the_relay_shape() {
        let buttons = [
            Button {
                custom_id: String::from("approve:1"),
                label: String::from("Approve"),
                style: ButtonStyle::Success,
            },
            Button {
                custom_id: String::from("deny:1"),
                label: String::from("Deny"),
                style: ButtonStyle::Danger,
            },
        ];
        assert_eq!(
            buttons_json(&buttons),
            json!([
                {"custom_id": "approve:1", "label": "Approve", "style": "success"},
                {"custom_id": "deny:1", "label": "Deny", "style": "danger"},
            ])
        );
    }
}

#[cfg(all(test, feature = "testing"))]
mod fake_tests {
    use super::*;
    use crate::testing::relay::{FakeRelay, RELAY_TOKEN};

    #[tokio::test]
    async fn a_send_and_a_dm_reach_the_relay_with_the_token() {
        let fake = FakeRelay::start().await.unwrap();
        let api = RelayApi::new(fake.url.clone(), RELAY_TOKEN);
        let channel = api.open_dm(Service::Slack, "U1").await.unwrap();
        assert_eq!(channel, "dm-U1");
        let button = Button {
            custom_id: String::from("approve:7"),
            label: String::from("Approve"),
            style: ButtonStyle::Success,
        };
        api.send_with_buttons(Service::Slack, &channel, "hi", &[button])
            .await
            .unwrap();
        let sent = fake.wait_for_sent(1).await;
        assert_eq!(sent[0].service, "slack");
        assert_eq!(sent[0].channel, "dm-U1");
        assert_eq!(sent[0].text, "hi");
        assert_eq!(sent[0].buttons, ["approve:7"]);
    }

    #[tokio::test]
    async fn a_wrong_token_is_an_http_error() {
        let fake = FakeRelay::start().await.unwrap();
        let api = RelayApi::new(fake.url.clone(), "wrong");
        let error = api
            .send_with_buttons(Service::Discord, "1", "hi", &[])
            .await
            .unwrap_err();
        assert!(
            matches!(error, ChannelError::Http { status: 401, .. }),
            "{error}"
        );
        assert_eq!(fake.refused(), 1);
    }
}
