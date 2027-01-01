//! The messages of the threads that got no answer (ADR
//! `a-side-thread-keeps-an-unanswered-message`).
//!
//! The store keeps each one at the end of its turn. Here the owner reads
//! them, sends them again and lets them go. A message that goes out again is
//! a new message of the queue, so the host runs it as any other one.

use std::sync::Arc;

use anyhow::{Context, Result};
use littleguy_core::subthread::Phase;
use littleguy_core::{SubthreadId, ThreadMessageId};
use littleguy_stores::SqliteStores;
use littleguy_stores::subthread_asks::Unanswered;
use littleguy_stores::subthreads::Subthread;

use super::{Threads, entry_of, now_ms, refused, unknown, why_not};
use crate::protocol::{Request, Response, UnansweredMessage};

/// The most characters of an error that the owner sees.
const ERROR_CHARS: usize = 400;

/// `error` in one line, cut at [`ERROR_CHARS`]. A provider can answer with a
/// whole page.
fn brief(error: &str) -> String {
    let line = error.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let start: String = chars.by_ref().take(ERROR_CHARS).collect();
    let more = if chars.next().is_some() { "…" } else { "" };
    format!("{start}{more}")
}

/// `message` as the protocol shows it.
fn shown(message: Unanswered) -> UnansweredMessage {
    UnansweredMessage {
        id: message.id,
        text: message.text,
        error: brief(&message.error),
        at_ms: message.at_ms,
    }
}

/// The answer for the thread `thread` with nothing to send or to let go.
fn nothing_in(thread: &Subthread) -> Response {
    refused(format!(
        "{} has no such message without an answer",
        entry_of(thread).name()
    ))
}

impl Threads {
    /// The answer to `request`, which is about the messages with no answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) fn unanswered(self: &Arc<Self>, request: &Request) -> Result<Response> {
        let Some(stores) = self.seed()?.stores(false)? else {
            return Ok(refused("no side thread has a message without an answer"));
        };
        match *request {
            Request::SubthreadResend {
                thread: None,
                message,
            } => self.resend_each(&stores, message),
            Request::SubthreadResend {
                thread: Some(id),
                message,
            } => self.resend(&stores, id, message),
            Request::SubthreadUnanswered { thread: id } => {
                if stores.subthread(id)?.is_none() {
                    return Ok(unknown(id));
                }
                let messages = stores.unanswered(id)?;
                Ok(Response::SubthreadUnanswered {
                    entries: messages.into_iter().map(shown).collect(),
                })
            }
            Request::SubthreadDismiss {
                thread: id,
                message,
            } => {
                let gone = stores.dismiss_unanswered(id, message)?;
                match stores.subthread(id)? {
                    None => Ok(unknown(id)),
                    Some(thread) if gone == 0 => Ok(nothing_in(&thread)),
                    Some(thread) => Ok(Response::Subthread {
                        entry: self.entry(&thread),
                    }),
                }
            }
            _ => Ok(refused("this is no request about a message of a thread")),
        }
    }

    /// Sends the messages of the thread `id` again that got no answer.
    fn resend(
        self: &Arc<Self>,
        stores: &SqliteStores,
        id: SubthreadId,
        only: Option<ThreadMessageId>,
    ) -> Result<Response> {
        let sent = stores.resend_unanswered(id, only, now_ms())?;
        let Some(thread) = stores.subthread(id)? else {
            return Ok(unknown(id));
        };
        if sent == 0 {
            return Ok(if thread.phase == Phase::Archived {
                why_not(&thread)
            } else {
                nothing_in(&thread)
            });
        }
        self.poke(id);
        Ok(Response::SubthreadsResent {
            messages: u64::try_from(sent).context("too many messages")?,
            threads: vec![self.entry(&thread)],
        })
    }

    /// Sends the messages of each open thread again that got no answer.
    fn resend_each(
        self: &Arc<Self>,
        stores: &SqliteStores,
        only: Option<ThreadMessageId>,
    ) -> Result<Response> {
        let (mut messages, mut threads) = (0, Vec::new());
        for thread in stores.subthreads()? {
            if thread.unanswered == 0 || thread.phase == Phase::Archived {
                continue;
            }
            if let Response::SubthreadsResent {
                messages: sent,
                threads: entries,
            } = self.resend(stores, thread.id, only)?
            {
                messages += sent;
                threads.extend(entries);
            }
        }
        Ok(Response::SubthreadsResent { messages, threads })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_one_line_with_a_bound() {
        assert_eq!(brief("HTTP 400:\n  <html>\n"), "HTTP 400: <html>");
        let long = brief(&"é".repeat(ERROR_CHARS + 1));
        assert_eq!(long.chars().count(), ERROR_CHARS + 1);
        assert!(long.ends_with('…'), "{long}");
        assert_eq!(brief(&"é".repeat(ERROR_CHARS)).chars().count(), ERROR_CHARS);
    }
}
