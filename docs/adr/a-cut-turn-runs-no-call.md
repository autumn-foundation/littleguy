# ADR: A cut turn runs no call

## Status

Accepted, 2026-12-16. Coder agents sent the same empty `run_code` call
again and again, in one tick and in each tick after it. The engine loop
guard stopped each run, and the next heartbeat did the same thing again.

It builds on [ADR: The window of the model bounds the op](the-window-of-the-model-bounds-the-op.md)
and [ADR: Code runs unasked on a throwaway box](code-runs-unasked-on-a-throwaway-box.md).

## Context

The engine runs no tool call of a turn that stops at `MaxTokens`. Such a
turn can end inside a call, so the call is not whole. The run ends as
`output_capped`. Each adapter must report every cut as `MaxTokens` for
this rule to hold. Two littleguy adapters did not:

- **The Claude adapter.** A turn can also stop at the context window of
  the model. The API then says `model_context_window_exceeded`. The
  adapter read that as `Unknown`, so the engine ran the cut call. A long
  coding op fills the window, and a long program is the call that the
  model writes last. So `run_code` ran with an empty input. The stream
  path also failed a cut turn as a `Decode` error, before the stop reason
  arrived.
- **The OpenAI-compatible adapter.** It read the arguments of a call only
  as JSON text. A provider that sends an object got a call with `{}`. A
  turn cut at `length` inside a call failed as a `Decode` error, where
  the engine adapter drops the cut call.

The empty call then got `missing field runtime`. That error says nothing
about the cause, and the model sent the same call again.

## Decision

- **Each cut is `MaxTokens`.** The Claude adapter maps `max_tokens` and
  `model_context_window_exceeded` to `MaxTokens`. The engine then ends
  the turn and runs none of its calls.
- **A cut call goes. Any other broken call fails.** The stream notes a
  tool input that is not JSON. When the stop reason arrives, a cut turn
  drops that block, and any other turn fails as `Decode`. The
  OpenAI-compatible adapter drops a broken call at `length`, as the
  engine adapter does.
- **No `{}` in place of arguments that the adapter cannot read.** The
  OpenAI-compatible adapter keeps an object, reads `null` as `{}`, and
  fails on each other form, on the plain path and on the stream.
- **An empty `run_code` call says why.** The host tool refuses a call
  with no `runtime` or no `code` before it runs anything. The error names
  the runtimes, says that a cut turn is the usual cause, and tells the
  model not to send the call again: send a shorter program, or write a
  long one to a file in parts.
- **An empty turn goes back with a note** (issue #462). A turn cut inside
  its only call holds nothing after the call goes. The Messages API
  refuses an empty message, so each later message of the conversation
  failed. The Claude adapter and the OpenAI-compatible adapter now send a
  short text in its place, and leave out a blank text block. The note
  keeps the user and assistant turns in order, and tells the model why
  its answer is missing. The stored transcript does not change, so a
  conversation that already failed works again.
- **An empty code call asks nobody.** Amended 2026-12-24 (issue #463). On
  the process and Firecracker backends, an empty `run_code` or `start_job`
  call raised an approval card that could never run. A call with a
  `runtime` and no `code` ran an empty program and reported a success. The
  tool policy now refuses each such call before the approval gate and
  before a cap, with the same text, on every backend.
- **A cut turn keeps its text.** Amended 2026-12-24 (issue #463). The
  engine drops a whole cut turn when it holds a call, so the person did not
  see its text. Both adapters now drop every call of a cut turn that has
  text. A Claude turn also ends at its last text, because the API takes no
  turn that ends in a thinking block. A cut turn with no text keeps its
  whole calls, so this rule never empties a turn.

## Consequences

- A cut turn of a tick ends as `output_capped`, with no empty call in
  the transcript. The next tick does not copy one.
- A turn cut at the window still ends without its call. The reset at the
  request cap of the window ADR remains the way out of a full window.
- The policy refuses an empty call before the engine `run_code` tool of
  the other backends reads it. So the error of that tool stays unseen.
