//! The chat channels of littleguy: Discord and Slack, natively or through
//! the chat relay of zerg.
//!
//! A channel turns the messages of one chat service into plain values, and
//! sends replies back. The daemon routes each message. A channel knows
//! nothing about agents.
//!
//! Feature `discord` builds the Discord channel and feature `slack` builds
//! the Slack channel. Feature `relay` builds the client of the zerg relay
//! (ADR `chat-through-zerg`). Each is on by default.

pub mod chat;
#[cfg(feature = "discord")]
pub mod discord;
#[cfg(feature = "relay")]
pub mod relay;
#[cfg(feature = "slack")]
pub mod slack;
#[cfg(feature = "testing")]
pub mod testing;

pub use chat::{
    Button, ButtonStyle, ChannelError, DmMessage, Service, first_message, split_message,
};
#[cfg(feature = "discord")]
pub use discord::{ButtonPress, DiscordRest, GatewayEvent};
#[cfg(feature = "relay")]
pub use relay::RelayApi;
#[cfg(feature = "slack")]
pub use slack::{SigningSecret, SlackApi, SlackEvent, SlackPress};
