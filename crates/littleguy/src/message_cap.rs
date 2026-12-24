//! The most that one message holds, and what to say about a longer one.
//!
//! The engine refuses a signal payload over its cap, and it names the
//! payload, not the message. So the owner reads the size and a way out
//! here instead (issue #578).

use autumn_harvest::builder::DEFAULT_MAX_SIGNAL_PAYLOAD_BYTES;
use autumn_harvest_agent::{Agent, AgentOp};
use autumn_harvest_sqlite::SqliteError;

/// Fails when the message `text` with the id `key` is over the cap before
/// the daemon adds a line to it. The size is the one that the engine
/// counts: the bytes of the op as JSON, where an escape such as `\n` takes
/// two.
///
/// A message just under the cap can pass here and still fail at the send,
/// because the daemon puts the clock line, and at times more, over it.
/// [`explain`] words that failure the same way.
///
/// # Errors
///
/// Returns an error that names the size and the cap.
pub fn check(text: &str, key: &str) -> anyhow::Result<()> {
    let payload = Agent::payload(&AgentOp::message_with_id(text, key));
    let bytes = payload.to_string().len() as u64;
    if bytes > DEFAULT_MAX_SIGNAL_PAYLOAD_BYTES {
        return Err(too_long(bytes, DEFAULT_MAX_SIGNAL_PAYLOAD_BYTES));
    }
    Ok(())
}

/// `error` of a send, in words for the person who wrote the message.
pub fn explain(error: SqliteError) -> anyhow::Error {
    match error {
        SqliteError::PayloadTooLarge {
            kind: "signal_payload",
            observed_bytes,
            cap_bytes,
        } => too_long(observed_bytes, cap_bytes),
        other => other.into(),
    }
}

fn too_long(bytes: u64, cap: u64) -> anyhow::Error {
    anyhow::anyhow!(
        "the message is too long: it takes {bytes} bytes as JSON, and one message holds at \
         most {cap}. Put the long part in a file and name the file in the message"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of a message with no text.
    fn empty() -> usize {
        Agent::payload(&AgentOp::message_with_id("", "k"))
            .to_string()
            .len()
    }

    #[test]
    fn a_message_at_the_cap_passes_and_one_byte_more_fails() {
        let room = usize::try_from(DEFAULT_MAX_SIGNAL_PAYLOAD_BYTES).unwrap() - empty();
        assert!(check(&"a".repeat(room), "k").is_ok());
        let error = check(&"a".repeat(room + 1), "k").unwrap_err().to_string();
        assert!(error.contains("262145 bytes"), "{error}");
        // The JSON counts, so a line break takes two bytes.
        assert!(check(&"\n".repeat(room / 2 + 1), "k").is_err());
    }

    #[test]
    fn another_error_of_the_engine_keeps_its_words() {
        let error = SqliteError::Unsupported(String::from("a thing"));
        let words = error.to_string();
        assert_eq!(explain(error).to_string(), words);
    }
}
