# ADR: The memory snapshot follows the message

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache` and
ADR `the-turn-key-binds-tools-and-model`, and changes where the Claude
adapter sends the memory snapshot.

## Context

The engine builds one system prompt: the system text, the skill listing,
then the memory snapshot. The engine reads the snapshot again at each op.
ADR `a-frozen-prefix-for-the-cache` puts a breakpoint after Tier 0, so a
memory edit keeps the tools and Tier 0 in the cache. But the snapshot is
still the last system text, and the prompt cache matches an exact byte
prefix over the tools, the system prompt and then the messages. So each
memory edit missed the cache for the whole conversation after the system
prompt. The read-only head of a tick did the same.

The thinking replay has the same gap. The signature of a thinking block
binds the system prompt, so the turn key hashes the system text. Each
memory edit dropped every thinking block of the window.

The current models take a system message in the middle of the messages,
with no beta: Opus 5.5, Opus 5, Opus 4.8, each Fable 5 and Mythos 5,
Sonnet 5.5 and Haiku 5.5. Sonnet 5 and older models do not. Such a
message must directly follow a user message. It must be the last message
or be directly followed by an assistant message. It is never the first
message.

## Decision

- **The snapshot goes in a system message after the opening of the op.**
  `claude::request_body` sends `{"role": "system", "content": snapshot}`
  in the messages. The top-level system prompt then holds Tier 0 alone,
  in one block with the breakpoint of its TTL.
- **The opening follows the rule of the mask.** The op opens at the first
  user message that holds no tool result after the last assistant message
  with no tool call. With no such answer, the first user message opens it.
  This is the boundary of ADR `old-tool-results-are-masked`, so the
  snapshot moves when the mask moves and at no other time. Inside an op
  the snapshot stays where it is, and each request of the op reads the
  cache through its last message.
- **The place obeys the rules of the API.** `claude::snapshot_slot` skips
  each user message right after the opening, such as a steer. So the
  system message follows a user message, and an assistant message
  follows it, or nothing does. The restored notes of a context reset and
  a booking start with an assistant call, so they follow the snapshot. A
  property test checks the rules on random histories.
- **No place means no move.** A history with no opening, such as one that
  ends with an answer, keeps the snapshot at the end of the system
  prompt for that request.
- **Only the models that take it.** `claude::takes_system_messages` names
  them. Every other model gets the body of before, byte for byte.
- **The split is defined once.** `prefix::split_snapshot` finds the last
  `MEMORY_HEAD`, and `prefix::system_blocks` and the Claude adapter both
  use it.
- **The request and the key agree.** One function builds the wire
  messages with the snapshot in its place. `request_body` sends them, and
  `turn_context` hashes them. The head of the key then holds Tier 0 alone,
  and the snapshot counts at its place in the messages. So the keys stay
  closed under a prefix: a moved snapshot changes the key of each turn
  after its old place and of no turn before it.
- **OpenAI and OpenRouter keep the snapshot in the system prompt.**
  OpenRouter does not document how it passes a system message in the
  middle of the messages to Anthropic.

## Consequences

- A memory edit between two ops changes no byte before the opening of the
  previous op. The tools, Tier 0 and the conversation through that
  opening read from the cache. A tick with the read-only head changes
  only the snapshot message.
- The snapshot moves at each new op, even with no memory edit. So each op
  writes the previous op again from its opening on, where before an op
  with no memory edit read it. The mask moves at the same boundary and
  already changes the previous op from its first large tool result on, so
  the extra write is the part of the previous op before that result.
- The thinking of an earlier op does not replay in a later op. Its key
  held the snapshot at the old place. The API takes all thinking removed
  or a leading run removed, so the request is valid. The thinking of the
  current op replays as before.
- A chat and a tick differ in their tools too, since only a chat gets the
  `memory` tool. So a tick still misses the cache of a chat at the tools.
  The snapshot no longer adds a second cause.
- The automatic breakpoint caches the growing conversation as before. The
  request uses the same two breakpoints. ADR
  `the-conversation-is-cached-across-messages` adds marks on the openings
  of the ops, and `claude::opening` finds them for the snapshot and the
  marks alike.
- Each kept thinking block misses once after the upgrade: its key held the
  snapshot in the head.
