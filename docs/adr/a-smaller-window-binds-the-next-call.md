# ADR: A smaller window binds the next call

## Status

Accepted, 2026-12-24. It fixes issue #486. It amends ADR
`the-window-moves-in-halves`, which puts the first wrapper on the window.

## Context

`window` is the number of messages of the conversation that each model call
sees. The owner makes it smaller and runs `lg reload`, and the README says
that the next message uses the new profile.

The engine trims the conversation only at the end of an op that it keeps,
with the window that the op read. It does not trim when it builds a request.
So the first request after the reload still held the old window.

The case that hurts is a conversation that the provider refuses as too long.
The engine keeps nothing of a refused op, so it trims nothing. Each message
then failed the same way, and a restart changed nothing. Only `lg new`
helped, and it drops the conversation.

## Decision

- **A wrapper cuts the history of each request to `window`.** littleguy
  depends on the published engine, so it cannot change the trim. A model
  wrapper changes what the provider sees.
- **The cut follows the rule of the engine.** It lands on a user message. It
  keeps the longest history of at most `window` messages. When no user
  message fits, the last exchange stays whole. So a history that the engine
  trimmed with the same window passes unchanged.
- **The cut never lands inside the current op.** The history ends at the
  last answer that called no tool. An answer that the answer check rejected
  ends no op, so the history ends before it.
- **The wrapper sits between the mask and the steady head**:
  `recapped(masked(capped(steady(profile))))`. The steady head then reads
  the window as the engine trims it.
- **It has no switch and no cargo feature.** `window` is a core setting, and
  this makes it true.
- **The kernel is `littleguy-core::window_start`.** `formal/verus` proves
  that a cut lands only at an allowed place, that the kept history fits when
  one can, and that no longer history would fit.

## Consequences

- A smaller window rescues a conversation that the provider refuses. The
  next message that succeeds makes the engine trim its own copy too.
- A larger window grows with the next messages. The engine dropped the older
  messages, so no request can bring them back.
- The engine counts `max_request_bytes` over its own copy, before the
  wrapper. A conversation over that cap still stops in the engine.
- An op that stopped with no answer, such as at `max_steps`, does not end
  the history. Its messages stay in each request until a later op answers.
- When the engine trims at a profile read, this wrapper changes nothing and
  can go.
