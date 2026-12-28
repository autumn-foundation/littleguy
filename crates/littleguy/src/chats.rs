//! The outbound side of each chat service: one place that sends a reply, a
//! notice with buttons, or a brief, on Discord or on Slack.
//!
//! With `[chat_relay]`, the relay of zerg carries each send of both
//! services (ADR `chat-through-zerg`). The relay wins over a native client,
//! and lg refuses a config that asks for both.
//!
//! A client arrives when its channel starts, after the daemon opens. So
//! each client sits in a `OnceLock`, and a send to a service that has no
//! client yet fails with [`ChannelError::Off`]. A build without the
//! feature of a service has no client for it, so each send to it fails
//! the same way.
//!
//! A text over the limit of one message goes out in parts. Each caller that
//! tries a failed text again sends it with a key, through
//! [`Chats::send_once`]. The next try then sends only the parts that did
//! not go out (ADR `a-retry-sends-only-what-is-left`).

#[cfg(any(feature = "discord", feature = "slack", feature = "chat-relay"))]
use std::sync::OnceLock;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

#[cfg(feature = "discord")]
use littleguy_channels::DiscordRest;
#[cfg(feature = "chat-relay")]
use littleguy_channels::RelayApi;
#[cfg(feature = "slack")]
use littleguy_channels::SlackApi;
use littleguy_channels::{Button, ChannelError, Service, first_message};
use littleguy_core::SenderId;

/// The most texts that keep their unsent rest. A caller can stop its tries,
/// so the oldest rest goes when one more comes.
const MAX_UNSENT: usize = 64;

/// The chat user who decides, such as `slack:U1`. Each clone reads the same
/// one, so a side thread sees a reload of the main chat at once, also in the
/// middle of a turn (ADR `a-side-thread-asks-in-the-chat`).
#[derive(Clone, Debug, Default)]
pub struct Approver(Arc<RwLock<Option<SenderId>>>);

impl Approver {
    /// An approver that starts as `now`.
    pub fn new(now: Option<SenderId>) -> Self {
        Self(Arc::new(RwLock::new(now)))
    }

    /// The approver of now.
    pub fn now(&self) -> Option<SenderId> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether `user` is the approver of now.
    pub fn is(&self, user: &SenderId) -> bool {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            == Some(user)
    }

    /// Makes `next` the approver of each clone.
    pub fn set(&self, next: Option<SenderId>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = next;
    }
}

/// The unsent rest of each text that went out in part, by its key, oldest
/// first. Its `Debug` form leaves the texts out.
#[derive(Default)]
struct Unsent(Mutex<VecDeque<(String, String)>>);

impl std::fmt::Debug for Unsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Unsent").finish_non_exhaustive()
    }
}

impl Unsent {
    /// The rest of the text with `key`, if a part of it went out.
    fn rest(&self, key: &str) -> Option<String> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.iter()
            .find(|(of, _)| of == key)
            .map(|(_, rest)| rest.clone())
    }

    /// Keeps `rest` for `key`. An empty rest forgets the key.
    fn set(&self, key: &str, rest: &str) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|(of, _)| of != key);
        if rest.is_empty() {
            return;
        }
        if kept.len() >= MAX_UNSENT {
            kept.pop_front();
        }
        kept.push_back((key.to_owned(), rest.to_owned()));
    }
}

/// The clients of the chat services that are on.
#[derive(Debug, Default)]
pub struct Chats {
    unsent: Unsent,
    #[cfg(feature = "discord")]
    discord: OnceLock<DiscordRest>,
    #[cfg(feature = "slack")]
    slack: OnceLock<SlackApi>,
    #[cfg(feature = "chat-relay")]
    relay: OnceLock<RelayApi>,
}

impl Chats {
    /// Gives Discord its client. The first client stays, because a second
    /// one is the same bot.
    #[cfg(feature = "discord")]
    pub fn set_discord(&self, rest: DiscordRest) {
        let _ = self.discord.set(rest);
    }

    /// Gives Slack its client. The first client stays.
    #[cfg(feature = "slack")]
    pub fn set_slack(&self, api: SlackApi) {
        let _ = self.slack.set(api);
    }

    /// Gives both services the relay of zerg. The first relay stays.
    #[cfg(feature = "chat-relay")]
    pub fn set_relay(&self, api: RelayApi) {
        let _ = self.relay.set(api);
    }

    /// Tells the relay of zerg that no request waits any more, so the
    /// messages that lg held come again now. The call runs on its own
    /// task. A failure only logs: zerg tries a held message again later on
    /// its own.
    #[cfg(feature = "chat-relay")]
    pub fn release_relay(&self) {
        let Some(relay) = self.relay.get().cloned() else {
            return;
        };
        crate::sprite_task::spawn(async move {
            if let Err(error) = relay.release().await {
                tracing::warn!(%error, "the relay did not take the release");
            }
        });
    }

    /// Sends `text` to `channel` on `service`.
    ///
    /// # Errors
    ///
    /// Returns an error when the service is off or the send fails.
    pub async fn send(
        &self,
        service: Service,
        channel: &str,
        text: &str,
    ) -> Result<(), ChannelError> {
        self.send_with_buttons(service, channel, text, &[]).await
    }

    /// Sends `text` to `channel` on `service`, with `buttons` under it.
    ///
    /// # Errors
    ///
    /// Returns an error when the service is off or the send fails.
    #[cfg_attr(
        not(any(feature = "discord", feature = "slack", feature = "chat-relay")),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            reason = "a build without a chat service has no call to wait on"
        )
    )]
    pub async fn send_with_buttons(
        &self,
        service: Service,
        channel: &str,
        text: &str,
        buttons: &[Button],
    ) -> Result<(), ChannelError> {
        #[cfg(feature = "chat-relay")]
        if let Some(relay) = self.relay.get() {
            return relay
                .send_with_buttons(service, channel, text, buttons)
                .await;
        }
        match service {
            #[cfg(feature = "discord")]
            Service::Discord => {
                let rest = self.discord.get().ok_or(ChannelError::Off(service))?;
                if buttons.is_empty() {
                    rest.send(channel, text).await
                } else {
                    rest.send_with_buttons(channel, text, buttons).await
                }
            }
            #[cfg(feature = "slack")]
            Service::Slack => {
                let api = self.slack.get().ok_or(ChannelError::Off(service))?;
                api.send_with_buttons(channel, text, buttons).await
            }
            #[cfg(not(all(feature = "discord", feature = "slack")))]
            _ => {
                let _ = (channel, text, buttons);
                Err(ChannelError::Off(service))
            }
        }
    }

    /// Sends `text` to `channel` on `service`, one message at a time. After
    /// a failure in the middle, the next call with the same `key` sends only
    /// the messages that did not go out, whatever its `text` says.
    ///
    /// The rest lives in memory. A restart between two tries sends the whole
    /// text again.
    ///
    /// # Errors
    ///
    /// Returns an error when the service is off or a send fails.
    pub async fn send_once(
        &self,
        key: &str,
        service: Service,
        channel: &str,
        text: &str,
    ) -> Result<(), ChannelError> {
        let kept = self.unsent.rest(key);
        let mut rest = kept.as_deref().unwrap_or(text);
        loop {
            let (message, after) = first_message(rest, service.max_message_chars());
            self.send(service, channel, message).await?;
            self.unsent.set(key, after);
            if after.is_empty() {
                return Ok(());
            }
            rest = after;
        }
    }

    /// Sends `text` as a direct message to the chat user `user`, such as
    /// `slack:U1`, under `key` as [`Self::send_once`] does.
    ///
    /// # Errors
    ///
    /// Returns an error when `user` names no chat service, the service is
    /// off, or a call fails.
    pub async fn dm_once(
        &self,
        key: &str,
        user: &SenderId,
        text: &str,
    ) -> Result<(), ChannelError> {
        let (service, id) = split_user(user)?;
        self.send_to_user(key, service, id, text).await
    }

    /// Sends `text` with `buttons` as a direct message to the chat user
    /// `user`, such as `slack:U1`.
    ///
    /// # Errors
    ///
    /// Returns an error when `user` names no chat service, the service is
    /// off, or a call fails.
    pub async fn dm(
        &self,
        user: &SenderId,
        text: &str,
        buttons: &[Button],
    ) -> Result<(), ChannelError> {
        let (service, id) = split_user(user)?;
        let channel = self.open_dm(service, id).await?;
        self.send_with_buttons(service, &channel, text, buttons)
            .await
    }

    /// Sends `text` to the direct message channel of the user `id` on
    /// `service`, under `key` as [`Self::send_once`] does. It opens the
    /// channel at each call, so a kept answer to a user reaches a service
    /// that was off at its first try.
    ///
    /// # Errors
    ///
    /// Returns an error when the service is off, or the open or the send
    /// fails.
    pub async fn send_to_user(
        &self,
        key: &str,
        service: Service,
        id: &str,
        text: &str,
    ) -> Result<(), ChannelError> {
        let channel = self.open_dm(service, id).await?;
        self.send_once(key, service, &channel, text).await
    }

    /// Opens the direct message channel of the user `id` on `service`.
    #[cfg_attr(
        not(any(feature = "discord", feature = "slack", feature = "chat-relay")),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            reason = "a build without a chat service has no call to wait on"
        )
    )]
    async fn open_dm(&self, service: Service, id: &str) -> Result<String, ChannelError> {
        #[cfg(feature = "chat-relay")]
        if let Some(relay) = self.relay.get() {
            return relay.open_dm(service, id).await;
        }
        match service {
            #[cfg(feature = "discord")]
            Service::Discord => {
                let rest = self.discord.get().ok_or(ChannelError::Off(service))?;
                rest.open_dm(id).await
            }
            #[cfg(feature = "slack")]
            Service::Slack => {
                let api = self.slack.get().ok_or(ChannelError::Off(service))?;
                api.open_dm(id).await
            }
            #[cfg(not(all(feature = "discord", feature = "slack")))]
            _ => {
                let _ = id;
                Err(ChannelError::Off(service))
            }
        }
    }
}

/// The service and the user id of the chat user `user`.
fn split_user(user: &SenderId) -> Result<(Service, &str), ChannelError> {
    Service::split_sender(user.as_str())
        .ok_or_else(|| ChannelError::Decode(format!("`{user}` is not a chat user")))
}

#[cfg(test)]
mod off_tests {
    use super::*;

    #[tokio::test]
    async fn a_service_without_a_client_is_off() {
        let chats = Chats::default();
        for service in Service::ALL {
            let error = chats.send(service, "1", "hi").await.unwrap_err();
            assert!(matches!(error, ChannelError::Off(off) if off == service));
        }
        let user = SenderId::new("slack:U1").unwrap();
        let error = chats.dm(&user, "hi", &[]).await.unwrap_err();
        assert!(matches!(error, ChannelError::Off(Service::Slack)));
    }

    #[test]
    fn the_unsent_texts_have_a_bound_and_stay_out_of_debug_output() {
        let unsent = Unsent::default();
        for n in 0..=MAX_UNSENT {
            unsent.set(&n.to_string(), "secret");
        }
        assert_eq!(unsent.rest("0"), None, "the oldest goes");
        assert_eq!(unsent.rest("1").as_deref(), Some("secret"));
        unsent.set("1", "");
        assert_eq!(unsent.rest("1"), None);
        assert!(!format!("{unsent:?}").contains("secret"));
    }
}

#[cfg(all(test, feature = "discord", feature = "slack"))]
mod tests {
    use littleguy_channels::testing::FakeDiscord;
    use littleguy_channels::testing::slack::{APP_TOKEN, BOT_TOKEN, FakeSlack};

    use super::*;

    #[tokio::test]
    async fn each_service_sends_on_its_own_client() {
        let chats = Chats::default();
        let slack_user = SenderId::new("slack:U1").unwrap();
        let error = chats.dm(&slack_user, "hi", &[]).await.unwrap_err();
        assert!(
            matches!(error, ChannelError::Off(Service::Slack)),
            "{error}"
        );
        let error = chats.send(Service::Discord, "1", "hi").await.unwrap_err();
        assert!(matches!(error, ChannelError::Off(Service::Discord)));
        let cli = SenderId::new("uid:1000").unwrap();
        assert!(chats.dm(&cli, "hi", &[]).await.is_err());

        let discord = FakeDiscord::start().await.unwrap();
        let slack = FakeSlack::start().await.unwrap();
        chats.set_discord(DiscordRest::new(discord.api_base.clone(), "token"));
        chats.set_slack(SlackApi::new(slack.api_base.clone(), BOT_TOKEN, APP_TOKEN));

        chats.dm(&slack_user, "to slack", &[]).await.unwrap();
        let discord_user = SenderId::new("discord:7").unwrap();
        chats.dm(&discord_user, "to discord", &[]).await.unwrap();
        assert_eq!(slack.posted()[0].channel, "DU1");
        assert_eq!(slack.posted()[0].text, "to slack");
        assert_eq!(discord.sent()[0].channel_id, "dm7");
        assert_eq!(discord.sent()[0].content, "to discord");
    }

    /// Whichever message fails, the tries together send each message one
    /// time, in order.
    #[tokio::test]
    async fn a_retry_sends_only_what_is_left_wherever_the_send_fails() {
        let text = format!("{}\n{}\n{}", "a".repeat(1_500), "é".repeat(4_100), "end");
        let whole = littleguy_channels::split_message(&text, 2_000);
        assert_eq!(whole.len(), 4);
        for good in 0..=whole.len() {
            let fake = FakeDiscord::start().await.unwrap();
            let chats = Chats::default();
            chats.set_discord(DiscordRest::new(fake.api_base.clone(), "token"));
            let contents =
                || -> Vec<String> { fake.sent().into_iter().map(|sent| sent.content).collect() };
            // Two failures in a row at one message.
            fake.fail_sends_after(good, 2);
            for _ in 0..2 {
                let sent = chats.send_once("k", Service::Discord, "1", &text).await;
                assert_eq!(sent.is_ok(), good == whole.len());
                if sent.is_ok() {
                    break;
                }
                assert_eq!(contents(), whole[..good]);
            }
            if good < whole.len() {
                chats
                    .send_once("k", Service::Discord, "1", &text)
                    .await
                    .unwrap();
            }
            assert_eq!(contents(), whole);
            // The text went out whole, so its key holds no rest.
            assert_eq!(chats.unsent.rest("k"), None);
        }
    }
}

#[cfg(all(test, feature = "chat-relay"))]
mod relay_tests {
    use littleguy_channels::testing::relay::{FakeRelay, RELAY_TOKEN};

    use super::*;

    #[tokio::test]
    async fn the_relay_carries_both_services() {
        let fake = FakeRelay::start().await.unwrap();
        let chats = Chats::default();
        chats.set_relay(RelayApi::new(fake.url.clone(), RELAY_TOKEN));
        let slack_user = SenderId::new("slack:U1").unwrap();
        chats.dm(&slack_user, "to slack", &[]).await.unwrap();
        let button = Button {
            custom_id: String::from("approve:3"),
            label: String::from("Approve"),
            style: littleguy_channels::ButtonStyle::Success,
        };
        chats
            .send_with_buttons(Service::Discord, "c9", "to discord", &[button])
            .await
            .unwrap();
        let sent = fake.wait_for_sent(2).await;
        assert_eq!(
            (sent[0].service.as_str(), sent[0].channel.as_str()),
            ("slack", "dm-U1")
        );
        assert_eq!(sent[0].text, "to slack");
        assert_eq!(
            (sent[1].service.as_str(), sent[1].channel.as_str()),
            ("discord", "c9")
        );
        assert_eq!(sent[1].buttons, ["approve:3"]);
    }
}
