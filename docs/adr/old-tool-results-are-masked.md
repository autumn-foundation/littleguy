# ADR: Old tool results are masked

## Status

Accepted, 2026-12-09. Mark asked for it after ADR
`a-frozen-prefix-for-the-cache`, which left it open. The research behind
that ADR measures 51 to 57% less cost when an agent hides old tool output,
and less context rot. Amended 2026-12-23 (issue #261): the mask also hides
the long arguments of earlier calls.

## Context

A durable assistant keeps one window across messages. The engine adds each
tool round to it, and only a context reset (ADR 0043) drops the results. So
a page that the assistant fetched three messages ago still costs its full
size in each later call. It also sits in the middle of a long window, where
recall is worst.

The engine has no mask. A mask in the engine would change its history, and
littleguy depends on the published engine. A model wrapper changes only what
the provider sees, as the owner profile does (ADR 0066).

A mask must not break the cache that ADR `a-frozen-prefix-for-the-cache`
keeps. A mask that moves on each request changes an early message on each
request, and the provider bills the whole window again each time.

## Decision

- **The mask moves when a message ends.** An op is one message. The model
  calls tools in rounds and ends with an answer that calls no tool. The last
  such answer is the boundary. Each tool result before it belongs to a
  message that ended. Inside an op no new answer comes, so each request of
  the op masks the same results and the cache holds. A steer of the owner
  adds a user message, not an answer, so it does not move the mask. The
  first request of each message writes the cache from the newly masked
  result on. An answer that the answer check rejected ends no op: the
  engine asks again in the same one. `window_cap::history_end` is this
  rule, and each wrapper of the model stack calls it.
- **A large result becomes a placeholder.** A result of more than
  `mask_tool_results_over` characters becomes one line: the tool, the size,
  and that the model can call the tool again. A smaller result stays,
  because a placeholder costs about as much. The default is 1000.
- **The call and its result keep their places.** Only the text changes, so
  each provider still pairs each call with its result.
- **A long argument becomes a placeholder too.** A note or a file that the
  assistant wrote is an argument of its call, so a 3,000-character write
  cost its size in each later call. Once the message ended, each string of
  more than `mask_tool_results_over` characters in the arguments becomes one
  line with its size. The keys, the short values and the shape stay, so the
  model still sees which note or file it wrote.
- **The soft mark leaves the arguments.** Inside an op, the mask of ADR
  `the-window-of-the-model-bounds-the-op` hides results only. The model
  still works from what it wrote in this task.
- **No tool takes a placeholder as a text.** A model can copy a placeholder
  from an earlier call into a new one, and a write would then put it over
  the real text. So each tool of lg refuses a call with a string that is
  only a placeholder. A text that quotes one in a longer text passes. The
  engine tools, such as `memory`, have no such check.
- **Two tools stay in full.** A `load_skill` body is know-how for the whole
  window, so the recipe keeps it out of compaction. The restored
  `save_progress` notes are the memory of a context reset. Their arguments
  stay too.
- **A placeholder names only a plain tool name.** A name with other
  characters reads as "a tool", so a placeholder carries no other words.
- **The wrapper wraps the live model and the batch model** of the
  assistant, as the owner profile does. The council, the reviewer and the
  refine proposer keep their own prompts.
- **A cargo feature, `masking`, on by default** (ADR 0026). A build without
  it sends each result in full and refuses a size over 0. The top-level key
  `mask_tool_results_over = 0` turns it off in a build with it. A reload
  applies a new size from the next message.
- **`config_summary` shows the size**, or null when masking is off.

## Consequences

- An earlier fetch, file read or search no longer costs its size in each
  later call. The model sees that the result existed and how large it was.
- The model calls a tool again to read a hidden result. A page may have
  changed in between. That is a fresh reading, as the `now` tool is.
- The engine keeps each result. The transcript, the history page, recall,
  replay and the nightly pass read the full text.
- The request cap counts the full window, because the engine checks it
  before the wrapper. So masking never makes the engine stop an op early.
  A context reset still comes at the same size.
- A thinking block of Claude replays by a hash of the window before it. A
  turn of an ended message gets a new hash once its results are masked, so
  the adapter sends it without its thinking block. The API takes an earlier
  turn without one.
- The flow labels belong to the run, so masking clears no taint.
