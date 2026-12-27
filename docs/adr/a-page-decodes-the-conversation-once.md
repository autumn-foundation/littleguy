# ADR: A page decodes the conversation once

## Status

Accepted, 2026-12-26. A Bolt performance run measured the chat page and
the polls of an open tab.

## Context

An open tab polls once a minute, all day: the chat polls its news, and
each other page polls the unread badge. Each poll reads the committed
state of the assistant beside the loop (ADR 0038). A chat page and a news
poll read it twice, once for the thread and once for the seen mark.

The state changes only when the engine records a new snapshot. Yet each
read did all of this again:

- decode the whole snapshot into an `AgentState`;
- build the thread from the transcript, and hash each turn;
- hash each turn a second time to find the seen mark.

On a badge poll after 60 longer messages, that was 71% of all
instructions of the request, with autumn-web and the socket in the count:
27.5% for the state read, 25.5% for the thread and 18.6% for the second
hash. The cost grows with the text in the window.

An op reads the state up to three times too: before the send, when the
goals settle, and for the answer.

## Decision

- **The state reader keeps what it decoded.** `StateReader::read_kept`
  decodes a snapshot once. It keeps the value until a read finds a newer
  snapshot, another run or another entity. A decode that fails or finds no
  state keeps nothing.
- **The reads share a `Conversation`.** It holds the `AgentState` and,
  once a read asked for it, the thread. Nothing changes it, so the pages
  and the op share it behind an `Arc`.
- **Each read still asks the database.** The reader checks the run and
  walks the new events as before. So no clock and no signal decides
  whether the kept value is current: the newest snapshot does.
- **The thread knows its hashes.** The unread count finds the seen mark in
  the hashes that the thread holds.

## Consequences

- The measurements are in [`docs/profiling.md`](../profiling.md). `cargo
  xtask profile daemon --pages N` gives them again.
- The daemon holds one decoded state beside the snapshot text that it held
  already. The engine bounds the size of a snapshot, and the window bounds
  the transcript.
- The test `a_kept_read_decodes_each_snapshot_once` checks that a new
  snapshot, a new run and another entity never answer with an old state.
  `the_reads_between_two_ops_share_one_conversation` checks that a kept
  thread answers as the loop does, which reads the state anew. A property
  test holds the unread count to the count that hashes each turn.
