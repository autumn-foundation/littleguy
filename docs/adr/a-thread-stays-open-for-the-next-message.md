# ADR: A thread stays open for the next message

## Status

Accepted, 2026-12-27. Mark approved it. It changes one point of ADR
`a-littleguy-has-side-threads`: the file of a thread closed right after
each turn.

## Context

The daemon of a side thread opened for a message and closed after it. Each
open runs the schema and the migrations of the engine again, and it reads
the schema for each new connection. The first op then prepares each
statement again. The transcript that the engine
keeps in memory is gone too, so the first model step fails before its call
and runs again. So a message to a thread cost about four times as much as
one to the main chat. An owner who talks to a thread sends the next message
soon.

## Decision

- **The daemon stays open for two minutes after a message or a decision of
  the owner.** The next one finds it open, and starts the time again.
- **A message of the main chat keeps nothing open.** The main chat can give
  jobs to many threads at once, and each open daemon holds memory.
- **An archive closes the thread at once.** The daemon closes before the
  checkouts of the thread go. A stop of `lg serve` closes each thread too.
- **An open thread that waits does not hold the Sprite.** The loop of the
  thread holds the Sprite while it works. With `[durability]` it holds it for
  `rpo_secs` more, so the shipper starts a pass before a pause can come. The
  shipper holds the Sprite for each pass itself.
- **A thread that rests is still rows on disk.** The linger only delays the
  close.

The queue of a thread ends when its last sender goes. So the linger is one
more sender, which the loop drops when the time ends. A request that comes
at that moment waits for the close and opens the thread again, as before.

## Consequences

- The measurements are in [`docs/profiling.md`](../profiling.md).
- A thread that the owner wrote to holds its memory for up to two minutes
  more.
- With `[durability]`, the last turn of a thread ships within `rpo_secs`, as
  a turn of the main chat does. Before, the close shipped it right after the
  turn. A host that dies in that time loses it.
- The config, the skills and the marks reach the open daemon at each
  message, as they reach a client that holds a thread open.
