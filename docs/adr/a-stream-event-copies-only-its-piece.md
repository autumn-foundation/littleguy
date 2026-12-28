# ADR: a stream event copies only its piece

## Status

Accepted, 2026-12-28.

## Context

A remote model streams an answer as one event for each token or few. Each
adapter read each event into a `serde_json::Value`. A value allocates a map,
a key and a string for each field, also for the fields that no adapter
reads. The Claude adapter then copied the whole text so far for each piece,
so the cost of an answer grew with the square of its length.

`cargo xtask profile daemon --answer 2000` puts numbers on it. The read of
the answer took 50% of the instructions of a message on the wire of Claude,
46% on Chat Completions and 36% on a ChatGPT plan.

## Decision

- The adapters read the events that carry a piece into typed structs
  (`Chunk`, `BlockDelta` and `Piece`). Their strings borrow from the event,
  unless JSON escapes a character.
- An event that does not parse as its struct goes through a `Value`, as
  before. A provider that sends a field in another shape still works. Both
  ways end in one function, and a property test compares them.
- The text of a Claude block grows in place.
- `SseFrames` copies the data of an event once.

## Consequences

- The cost of a piece no longer depends on the length of the answer. A
  message with an answer of 2,000 pieces costs 27% fewer instructions on the
  wire of Claude, 22% on Chat Completions and 17% on a ChatGPT plan.
- A field that an adapter does not read is only skipped. So an event with a
  number out of range in such a field no longer fails the answer.
- A new field that an adapter needs goes into the struct and into its `of`
  function. The property test covers it once its key is in the test.
