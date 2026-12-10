# ADR: A leader warms the cache

## Status

Accepted, 2026-12-10. It follows ADR 0044, which gives the assistant the
`sweep` tool, and ADR `a-frozen-prefix-for-the-cache`.

## Context

One `sweep` call reads many sources. The engine runs each source as a
read-only child run of the `research` kind. With `concurrency` over 1 in
`[research]`, the engine starts the children in waves, and the children of
a wave start at the same time.

Each child sends the same tools and the same system prompt. Only the
instruction about its source differs. So the children share a long prefix.
The provider caches a prefix as an exact byte match, but a cache entry is
readable only after the first response with that prefix starts. Children
that start together all miss, and each one pays a cache write for the same
prefix. A wave of 8 paid 8 writes where 1 write and 7 reads would do.

littleguy depends on the published engine, so it cannot change how a sweep
starts its children. A model wrapper sees each call and can choose when the
call starts.

## Decision

- **The first call of a wave goes alone.** The wrapper `warm` keeps one
  slot per prefix. The first call with a prefix and no slot becomes the
  leader. Each later call with that prefix waits until the leader returns.
- **Only the first call of a draw waits.** A call waits when it has a draw
  id, at least one tool, and no assistant message yet. A source run has a
  draw id. A call of the main loop has none, and a later call of a source
  run has an answer, so neither waits.
- **The key is the prefix.** It is the SHA-256 of the tools as JSON and of
  each leading system text, each with its length first. The user message
  is not in it. Two prefixes never share a slot.
- **A leader that fails releases its followers.** The leader signals the
  followers on each way out: an answer, an error, or a dropped call. After
  an error the slot is free again, so the next call leads.
- **The wait has a bound.** A follower waits `warm_wait_secs` at most, 120
  seconds by default. It then goes, warm or not. A slow leader costs a wave
  this much time at most.
- **A warm prefix passes at once.** A prefix that a call answered in the
  last 270 seconds goes with no wait. That is the five minutes of the
  shortest provider cache, less a margin of 30 seconds. Each answer moves
  the time forward, as a cache read does.
- **A small prefix never waits.** A prefix under 2048 bytes of tools and
  system text goes at once. The current Claude models cache no prefix
  under 512 tokens, about 2048 bytes, so a wait gains nothing.
- **The wrapper changes only timing.** It sends each request as it got it.
- **It sits next to the provider of the main model.** The key is then the
  prefix as sent, with the tools that ADR `a-tick-shows-the-chat-tools`
  adds. The batch model has no gate: a batch call does not stream, and it
  waits for its batch anyway.
- **The owner can turn it off.** `warm_first = false` in `[research]`
  turns the gate off. With `concurrency = 1` the children never start
  together, so the daemon adds no gate.

## Consequences

- A wave of N children pays one cache write and N - 1 reads for the shared
  prefix, when the leader answers within the wait.
- The followers of a wave start later by the time of the first answer of
  the leader. A sweep takes longer by about one model call per wave that
  finds the prefix cold. A wave that finds it warm loses no time.
- The wrapper keeps at most 64 slots. A prefix past that goes untracked
  and at once, as before this change.
- The 270 seconds are short for a prefix with an hour of cache. Then a wave
  waits for a leader once more than it must. It loses time, never money.
- The `research` feature now needs the `sha2` crate.
