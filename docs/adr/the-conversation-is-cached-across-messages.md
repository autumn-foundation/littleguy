# ADR: The conversation is cached across messages

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache` and
ADR `the-memory-snapshot-follows-the-message`, and adds the cache marks
that the Claude adapter puts on the messages.

## Context

The prompt cache matches an exact byte prefix over the tools, the system
prompt and the messages. It writes an entry only at a `cache_control`
mark. A request may carry four marks, the top-level one included. A mark
reads an entry only when the entry ends at most 20 blocks before it.

The Claude adapter sent two marks. Tier 0 carried a mark of
`prefix_cache_ttl`, one hour by default. The top-level mark cached the
request through its last block for five minutes. So the next op read the
conversation only in two cases:

- The owner answered within five minutes. An owner who reads, thinks and
  writes back often takes longer, and the entry was gone.
- The last request of the previous op ended at most 20 blocks before a
  mark of the next one. The top-level mark of the next op sits at its
  own end, so one round of wide parallel calls put the old entry out of
  reach.

Each miss wrote the whole conversation again at 1.25 times the input
price. Inside an op the same lookback failed after a wide round: the
next request had nothing to read through the previous one.

Some requests are asked once. The reviewer, the consolidation pass and
the refine proposer send one question with no tools and get one answer.
No later request starts with their messages. Their top-level mark wrote
an entry at 1.25 times the input price that nothing read.

## Decision

- **The opening of each op carries a mark.** `claude::opening` finds the
  message that opens the current op with the rule of ADR
  `the-memory-snapshot-follows-the-message`, the boundary of the mask.
  `claude::snapshot_slot` uses it too, so the snapshot and the marks move
  at one boundary.
- **The first request of an op marks two openings.** It marks the
  opening of the previous op and its own opening with the mark of
  `prefix_cache_ttl`. Each request of op k marks the opening of op k,
  and the first request of op k+1 marks it again. The bytes through that
  opening do not change between the two: the mask, the snapshot and the
  dropped thinking all change what comes after it. So op k+1 reads the
  cache through the opening of op k, for an hour by default, whatever
  the length of op k.
- **A request inside an op marks where the previous request ended.** It
  marks its own opening for `prefix_cache_ttl`, and the last user
  message before the newest assistant message for five minutes. The
  previous request of the op ended there, and its top-level mark wrote an
  entry there. So the next request reads it, however many blocks a round
  of parallel calls added.
- **The snapshot does not count as the end of a request.** The snapshot
  message sits between the opening and the first call. The request after
  the first call therefore ended at the opening, and it still marks the
  two openings.
- **The top-level mark stays, with two exceptions.** It goes when the
  last block already carries a mark, as when the opening is the last
  message: a second mark there adds nothing, and the API refuses the two
  when their lifetimes differ. It goes too on a one-shot request.
- **A one-shot request carries the Tier 0 mark alone.**
  `prefix::extendable` is false for a request with no tools, no answer
  and no draw. Such a request gets no message marks and no top-level
  mark. A council member carries a draw: its sibling draws ask the same
  messages within seconds, so it keeps the top-level mark of five
  minutes. It gets no message marks, because no later message follows
  it (`prefix::converses`).
- **The rules of the API hold.** A request carries the Tier 0 mark, two
  message marks and the top-level mark at most: four. Each one-hour mark
  comes before each five-minute mark, because the openings come before
  the end of the previous request. With `prefix_cache_ttl = "5m"` every
  mark is five minutes. A system message never carries a mark. A mark
  goes on the last content block of a message. A test checks the rules on
  random histories.
- **The marks bind nothing.** A mark does not change the cached prefix or
  the validity of a thinking block. The turn key and the sent digest
  ignore them.
- **OpenRouter gets the one-shot rule only.** Claude on OpenRouter loses
  the top-level mark on a one-shot request. It gets no message marks in
  this change.

## Consequences

- The first request of a new op reads the previous op through its
  opening for an hour, not five minutes, after a memory edit too. It
  writes from that opening on: the end of the previous op, which the mask
  changed anyway, and the new opening.
- Each opening is written once at the one-hour price, two times the
  input price, where the top-level mark wrote it at 1.25. One read of a
  long conversation after five minutes pays for that many times over.
- A request inside an op reads the previous request in full after a wide
  round of parallel calls.
- The reviewer, the consolidation pass and the refine proposer stop
  paying for a write that nothing reads. They still read and write
  Tier 0.
- THE STANDING CACHE TEST in `claude.rs` builds the requests of op k and
  the first request of op k+1, with the mask, a memory edit and the
  restored notes, and checks that the bytes through the opening of op k
  are the same and that each request marks it.
- A window trim of the engine that cuts before the opening of the
  previous op changes the prefix, and the next op misses as before.
- OpenRouter still caches the conversation of Claude through the
  top-level mark only. Message marks there wait for a measure of how much
  littleguy runs Claude through OpenRouter.
