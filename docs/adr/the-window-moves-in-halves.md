# ADR: The window moves in halves

## Status

Accepted, 2026-12-10. Mark decided it: the default window grows from 40 to
80 messages, and the head of the window moves in jumps of half the window.
It follows ADR `the-conversation-is-cached-across-messages`, which caches
the conversation from one op to the next.

## Context

The prompt cache matches an exact byte prefix over the tools, the system
prompt and the messages. ADR `the-conversation-is-cached-across-messages`
marks the opening of each op, so the next op reads the conversation from
the cache.

That holds only while the head of the conversation stays the same. The
engine keeps at most `window` messages. At the end of each op it drops the
oldest messages, and it cuts at a user message. Once the window is full,
the head moves at each op. The first message after the system prompt is
then new at each op, and the cache misses the whole conversation each
time. A full window of 40 messages paid the write price for all of it at
each message.

littleguy depends on the published engine, so it cannot change the trim. A
model wrapper changes only what the provider sees, as the mask of old tool
results does (ADR `old-tool-results-are-masked`). A wrapper cannot show
more than the engine keeps. It can only hide more from the front.

## Decision

- **The head holds at an anchor.** The anchor is a user message of the
  window. The wrapper sends the system messages, then each message from
  the anchor on. While the engine keeps the anchor, the head stays, and
  each op reads the conversation from the cache.
- **The anchor jumps by about half the window.** When the engine drops the
  anchor, the wrapper picks the latest user message that keeps at least
  half the window of history, and cuts there. History then grows from half
  the window back to the whole window, and the head jumps again. So the
  model sees between half the window and the whole window, and the head
  moves about once per half a window of messages, not at each op.
- **The window grows from 40 to 80 messages.** With the jumps, the model
  sees 40 to 80 messages, at least as many as the old full window.
- **A cut never lands inside the current op.** The places to cut are the
  user messages of text alone before the last answer that called no tool,
  the boundary that the mask uses too. A place where a call still waits
  for its result does not count. So each tool result keeps its call.
- **The anchor is the digest of its text.** It is the SHA-256 of the text
  parts of its user message. The wrapper keeps one anchor per Tier 0 of
  the system prompt, for a few Tier 0 texts. The memory snapshot is not
  in the key, so a memory edit keeps the anchor. A tick shares Tier 0 and
  the window with the chats, and only its snapshot head differs, so it
  shares their anchor. An agent with another system prompt, such as a
  research worker, keeps its own.
- **A fresh start sends the whole window once.** With no anchor yet, the
  first place becomes the anchor and nothing is cut. When the engine drops
  it, the jump rule takes over.
- **With no place that keeps half the window, nothing is cut.** A context
  reset, for example, leaves a short window. The stored anchor stays.
- **The wrapper sits inside the mask**: `recapped(masked(steady(profile)))`,
  for the live model and the batch model. The mask reads the whole window,
  so its boundary is the same with the switch on or off.
- **A cargo feature, `steady-window`, on by default** (ADR 0026). The
  top-level key `steady_window = false` turns it off in a build with it. A
  build without it refuses `steady_window = true` at start and at a reload.
  A reload applies a new window or switch from the next op. ADR
  `a-smaller-window-binds-the-next-call` makes that true for a smaller
  window.
- **`config_summary` shows the switch**, false when the build or the config
  sends the whole window.

## Consequences

- Most ops read the whole conversation from the cache. One op in several
  writes it again, when the head jumps.
- The model sees fewer messages right after a jump: half the window, 40
  messages by default. The engine still keeps 80, and recall reads them.
- The engine counts the request cap over its own window, before the
  wrapper. So a cut never makes the engine stop an op early.
- A reload builds a new harness and so a new wrapper. The first op after
  it sends the whole window, as a fresh start does.
- Two user messages with the same text match the same anchor. The earliest
  copy wins. A copy holds only while it keeps half a window, so a late
  copy never shrinks the window when the engine drops the first one. A
  jump picks only a text that no earlier place repeats, so the head does
  not move back at the next request. The clock line at the head of each
  message makes such a pair rare, but a tick with no clock repeats its
  text.
- A jump changes the context before each earlier assistant turn. The Claude
  adapter keys a thinking block by that context, so the turns before the
  jump go without their thinking blocks once. The API takes an earlier turn
  without one.
