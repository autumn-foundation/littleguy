//! Instruction counts of the read of a streamed answer under callgrind
//! (ADR `profile-under-valgrind`).
//!
//! A remote model sends one event for each token or few, and each event
//! reaches the daemon in a network chunk of its own. Each bench reads one
//! whole answer, from its bytes to the message. The wire is built in the
//! setup, so its cost is not counted. The three lengths show whether the
//! cost of one event grows with the answer. Run them with
//! `cargo xtask profile bench`.
#![expect(
    missing_docs,
    reason = "the gungraun macros generate undocumented modules"
)]
#![cfg_attr(
    target_os = "linux",
    expect(
        clippy::significant_drop_tightening,
        reason = "the gungraun macros on Linux hold a profiling lock to the end"
    )
)]

use std::cell::Cell;
use std::hint::black_box;

use gungraun::prelude::*;
use littleguy_models::claude::{self, SseFrames};
use littleguy_models::openai;
use serde_json::{Value, json};

/// The words of an answer, with the line ends that JSON escapes.
const WORDS: [&str; 16] = [
    "The ", "ferry ", "to ", "Belem ", "leaves ", "at ", "**nine**", ".\n\n", "- take ", "the ",
    "tram\n", "- book ", "`lunch` ", "for ", "two", ".\n\n",
];

/// The network chunks of `events`, one for each.
fn chunks(events: Vec<Value>) -> Vec<Vec<u8>> {
    events
        .into_iter()
        .map(|event| format!("data: {event}\n\n").into_bytes())
        .collect()
}

/// The first `pieces` words, over and over.
fn words(pieces: usize) -> impl Iterator<Item = &'static str> {
    WORDS.into_iter().cycle().take(pieces)
}

/// A turn of Claude with one block, which gets each of `deltas`.
fn claude_turn(block: &Value, deltas: impl Iterator<Item = Value>, stop: &str) -> Vec<Vec<u8>> {
    let mut events = vec![
        json!({"type": "message_start", "message": {"id": "msg_01", "type": "message",
            "role": "assistant", "model": "claude-sonnet-5", "content": [], "stop_reason": null,
            "usage": {"input_tokens": 900, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": block}),
    ];
    events.extend(
        deltas.map(|delta| json!({"type": "content_block_delta", "index": 0, "delta": delta})),
    );
    events.extend([
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": stop},
            "usage": {"output_tokens": 900}}),
        json!({"type": "message_stop"}),
    ]);
    chunks(events)
}

/// A text answer of Claude.
fn claude_text(pieces: usize) -> Vec<Vec<u8>> {
    claude_turn(
        &json!({"type": "text", "text": ""}),
        words(pieces).map(|word| json!({"type": "text_delta", "text": word})),
        "end_turn",
    )
}

/// A call of `write_file` of Claude, with a text of `pieces` pieces.
fn claude_input(pieces: usize) -> Vec<Vec<u8>> {
    claude_turn(
        &json!({"type": "tool_use", "id": "toolu_01", "name": "write_file", "input": {}}),
        std::iter::once("{\"path\": \"trip.md\", \"text\": \"")
            .chain(words(pieces).map(|word| if word.contains('\n') { "\\n" } else { word }))
            .chain(std::iter::once("\"}"))
            .map(|piece| json!({"type": "input_json_delta", "partial_json": piece})),
        "tool_use",
    )
}

/// An answer of Chat Completions whose choices have each of `deltas`.
fn openai_answer(deltas: impl Iterator<Item = Value>, finish: &str) -> Vec<Vec<u8>> {
    let chunk = |choices: &Value, usage: &Value| {
        json!({"id": "chatcmpl-01", "object": "chat.completion.chunk", "created": 1_798_000_000,
            "model": "gpt-5", "system_fingerprint": "fp_01", "choices": choices, "usage": usage})
    };
    let mut events: Vec<Value> = deltas
        .map(|delta| {
            let choice =
                json!({"index": 0, "delta": delta, "logprobs": null, "finish_reason": null});
            chunk(&json!([choice]), &Value::Null)
        })
        .collect();
    events.push(chunk(
        &json!([{"index": 0, "delta": {}, "finish_reason": finish}]),
        &Value::Null,
    ));
    events.push(chunk(
        &json!([]),
        &json!({"prompt_tokens": 900, "completion_tokens": 900}),
    ));
    let mut chunks = chunks(events);
    chunks.push(b"data: [DONE]\n\n".to_vec());
    chunks
}

/// A text answer of Chat Completions.
fn openai_text(pieces: usize) -> Vec<Vec<u8>> {
    openai_answer(words(pieces).map(|word| json!({"content": word})), "stop")
}

/// A call of `write_file` of Chat Completions, with a text of `pieces`
/// pieces.
fn openai_input(pieces: usize) -> Vec<Vec<u8>> {
    let first = json!({"tool_calls": [{"index": 0, "id": "call_01", "type": "function",
        "function": {"name": "write_file", "arguments": "{\"path\": \"trip.md\", \"text\": \""}}]});
    let rest = words(pieces)
        .map(|word| if word.contains('\n') { "\\n" } else { word })
        .chain(["\"}"])
        .map(|piece| json!({"tool_calls": [{"index": 0, "function": {"arguments": piece}}]}));
    openai_answer(std::iter::once(first).chain(rest), "tool_calls")
}

/// The body that the events of `wire` build, with `event` for each and
/// `finish` at the end. The text pieces count, as the live sink takes them.
macro_rules! read {
    ($assembler:ty, $wire:expr) => {{
        let mut frames = SseFrames::default();
        let mut stream = <$assembler>::default();
        let shown = Cell::new(0);
        for chunk in black_box($wire) {
            for data in frames.push(&chunk) {
                let took = stream.event(&data, &|piece| shown.set(shown.get() + piece.len()));
                assert!(took.is_ok());
            }
        }
        black_box(shown.get());
        black_box(stream.finish())
    }};
}

#[library_benchmark]
#[bench::text_500(claude_text(500))]
#[bench::text_2000(claude_text(2000))]
#[bench::text_8000(claude_text(8000))]
#[bench::input_2000(claude_input(2000))]
fn claude_wire(wire: Vec<Vec<u8>>) -> bool {
    read!(claude::StreamAssembler, wire).is_ok()
}

#[library_benchmark]
#[bench::text_500(openai_text(500))]
#[bench::text_2000(openai_text(2000))]
#[bench::text_8000(openai_text(8000))]
#[bench::input_2000(openai_input(2000))]
fn openai_wire(wire: Vec<Vec<u8>>) -> bool {
    read!(openai::StreamAssembler, wire).is_ok()
}

library_benchmark_group!(name = streams, benchmarks = [claude_wire, openai_wire]);

main!(library_benchmark_groups = streams);
