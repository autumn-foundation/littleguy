//! The model of `cargo xtask profile daemon --answer N`: a server on a
//! loopback port that streams each answer in N pieces, as a remote model
//! does while it writes.
//!
//! The offline model answers in one piece, so it hides what the daemon
//! pays for each piece of a real answer.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use smop::prelude::*;

/// The API that the server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Wire {
    /// The Messages API of Claude.
    Claude,
    /// Chat Completions, as `OpenAI` and `OpenRouter` stream it.
    Openai,
    /// The Responses API of a `ChatGPT` plan, through a relay.
    Plan,
}

/// The pause after each piece. A model writes slower than a socket reads,
/// so each piece reaches the daemon alone.
const PAUSE: Duration = Duration::from_millis(2);

/// The words of an answer: prose, a list, bold text and code, with the line
/// ends that JSON escapes.
const WORDS: [&str; 16] = [
    "The ", "ferry ", "to ", "Belem ", "leaves ", "at ", "**nine**", ".\n\n", "- take ", "the ",
    "tram\n", "- book ", "`lunch` ", "for ", "two", ".\n\n",
];

impl Wire {
    /// The arguments of `lg serve` that select the model.
    pub const fn args(self) -> [&'static str; 4] {
        match self {
            Self::Claude => ["--model", "claude", "--model-name", "claude-sonnet-5"],
            Self::Openai => ["--model", "openai", "--model-name", "gpt-5"],
            Self::Plan => ["--model", "chatgpt-plan", "--model-name", "gpt-5"],
        }
    }

    /// The variables that send its calls to the server at `at`.
    pub fn env(self, at: SocketAddr) -> [(&'static str, String); 2] {
        match self {
            Self::Claude => [
                ("ANTHROPIC_API_KEY", String::from("none")),
                ("LG_CLAUDE_ENDPOINT", format!("http://{at}/v1/messages")),
            ],
            Self::Openai => [
                ("OPENAI_API_KEY", String::from("none")),
                ("LG_BASE_URL", format!("http://{at}/v1")),
            ],
            Self::Plan => [
                ("LG_CHATGPT_PLAN_TOKEN", String::from("none")),
                ("LG_BASE_URL", format!("http://{at}/v1")),
            ],
        }
    }

    /// The read of one streamed answer, in a callgrind summary.
    const fn read_fn(self) -> &'static str {
        match self {
            Self::Claude => {
                "<littleguy_models::claude::ClaudeModel as autumn_harvest_agent::model::AgentModel>::chat_stream::{closure#0} "
            }
            Self::Openai => {
                "<littleguy_models::openai::OpenAiModel as autumn_harvest_agent::model::AgentModel>::chat_stream::{closure#0} "
            }
            Self::Plan => "<littleguy_models::chatgpt_plan::PlanModel>::answer::{closure#0} ",
        }
    }

    /// The data of each event of an answer of `pieces` pieces.
    fn events(self, pieces: u32) -> Vec<String> {
        let words = WORDS.iter().cycle().zip(0..pieces).map(|(word, _)| word);
        match self {
            Self::Claude => {
                let mut events = vec![
                    serde_json::json!({"type": "message_start", "message": {
                        "id": "msg_01", "type": "message", "role": "assistant",
                        "model": "claude-sonnet-5", "content": [], "stop_reason": null,
                        "usage": {"input_tokens": 900, "output_tokens": 1}}}),
                    serde_json::json!({"type": "content_block_start", "index": 0,
                        "content_block": {"type": "text", "text": ""}}),
                ];
                events.extend(words.map(|word| {
                    serde_json::json!({"type": "content_block_delta", "index": 0,
                        "delta": {"type": "text_delta", "text": word}})
                }));
                events.extend([
                    serde_json::json!({"type": "content_block_stop", "index": 0}),
                    serde_json::json!({"type": "message_delta",
                        "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": pieces}}),
                    serde_json::json!({"type": "message_stop"}),
                ]);
                events.iter().map(ToString::to_string).collect()
            }
            Self::Openai => {
                let chunk = |choices: &serde_json::Value, usage: &serde_json::Value| {
                    serde_json::json!({"id": "chatcmpl-01", "object": "chat.completion.chunk",
                        "created": 1_798_000_000, "model": "gpt-5", "system_fingerprint": "fp_01",
                        "choices": choices, "usage": usage})
                    .to_string()
                };
                let none = serde_json::Value::Null;
                let mut events: Vec<String> = words
                    .map(|word| {
                        chunk(
                            &serde_json::json!([{"index": 0, "delta": {"content": word},
                                "logprobs": null, "finish_reason": null}]),
                            &none,
                        )
                    })
                    .collect();
                events.push(chunk(
                    &serde_json::json!([{"index": 0, "delta": {}, "finish_reason": "stop"}]),
                    &none,
                ));
                events.push(chunk(
                    &serde_json::json!([]),
                    &serde_json::json!({"prompt_tokens": 900, "completion_tokens": pieces}),
                ));
                events.push(String::from("[DONE]"));
                events
            }
            Self::Plan => {
                let mut text = String::new();
                let mut events = Vec::new();
                for (n, word) in words.enumerate() {
                    text.push_str(word);
                    events.push(
                        serde_json::json!({"type": "response.output_text.delta",
                            "sequence_number": n, "item_id": "msg_01", "output_index": 0,
                            "content_index": 0, "delta": word, "logprobs": []})
                        .to_string(),
                    );
                }
                events.push(
                    serde_json::json!({"type": "response.completed", "response": {
                        "id": "resp_01", "status": "completed",
                        "output": [{"type": "message", "role": "assistant",
                            "content": [{"type": "output_text", "text": text}]}],
                        "usage": {"input_tokens": 900, "output_tokens": pieces}}})
                    .to_string(),
                );
                events
            }
        }
    }
}

/// Starts the server on a free loopback port. Its threads end with the
/// process.
pub fn serve(wire: Wire, pieces: u32) -> Result<SocketAddr> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).context("binding the model server")?;
    let at = listener.local_addr()?;
    let events = wire.events(pieces);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let events = events.clone();
            // A client that goes away ends its own answer only.
            std::thread::spawn(move || answer(stream, &events));
        }
    });
    Ok(at)
}

/// Reads one request and streams `events` as its answer.
fn answer(mut stream: TcpStream, events: &[String]) -> Result<()> {
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            break;
        }
        length = content_length(&line).unwrap_or(length);
    }
    std::io::copy(&mut reader.take(length), &mut std::io::sink())?;
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    )?;
    for data in events {
        stream.write_all(format!("data: {data}\n\n").as_bytes())?;
        std::thread::sleep(PAUSE);
    }
    Ok(())
}

/// The value of `line` when it is the `content-length` header.
fn content_length(line: &str) -> Option<u64> {
    let (name, value) = line.split_once(':')?;
    name.eq_ignore_ascii_case("content-length")
        .then(|| value.trim().parse().ok())
        .flatten()
}

/// The line of the summary on the read of `answers` streamed answers of
/// `pieces` pieces each: the cost of one piece, from the body of the
/// request to the whole message. Callgrind counts each poll of the read as
/// a call, so the pieces divide the cost.
pub fn line(tree: &str, wire: Wire, answers: u32, pieces: u32) -> Option<String> {
    let read = u64::from(answers) * u64::from(pieces);
    if read == 0 {
        return None;
    }
    let (cost, _) = super::per_call(tree, wire.read_fn())?;
    Some(format!(
        "answer read: {} instructions per piece, {read} pieces",
        cost / read
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_streams_each_piece_of_an_answer() -> Result<()> {
        for (wire, extra) in [(Wire::Claude, 5), (Wire::Openai, 3), (Wire::Plan, 1)] {
            let at = serve(wire, 20)?;
            let mut stream = TcpStream::connect(at)?;
            stream.write_all(b"POST / HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}")?;
            let mut answer = String::new();
            stream.read_to_string(&mut answer)?;
            assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
            assert_eq!(answer.matches("data: ").count(), 20 + extra, "{wire:?}");
            assert!(answer.contains("ferry "), "{wire:?}");
        }
        Ok(())
    }

    #[test]
    fn the_line_divides_the_read_by_the_pieces() {
        let tree = format!(
            " 9,000 ( 8.00%)  < /src/recap.rs:poll (6x) [/lg]\n 9,000 ( 8.00%)  *  /src/openai.rs:{}[/lg]\n",
            Wire::Openai.read_fn()
        );
        assert_eq!(
            line(&tree, Wire::Openai, 3, 10).as_deref(),
            Some("answer read: 300 instructions per piece, 30 pieces")
        );
        assert_eq!(line(&tree, Wire::Openai, 3, 0), None);
        assert_eq!(line(&tree, Wire::Claude, 3, 10), None);
    }

    #[test]
    fn the_length_of_a_request_is_read_from_its_header() {
        assert_eq!(content_length("Content-Length: 12\r\n"), Some(12));
        assert_eq!(content_length("content-type: a\r\n"), None);
    }
}
