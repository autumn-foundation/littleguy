# ADR: A colleague is not the owner

## Status

Accepted, 2026-12-06. Mark agreed the zerg design "agents that raise
agents" (zerg ADR `agents-that-raise-agents`): the words of the agent
that raised a child are a colleague's request, not the owner's. This ADR
is the littleguy side of that design.

## Context

zerg lets an agent, such as the board guest `guest:vesper`, raise
littleguys for the owner. The raiser talks to its child with
`fleet_chat` and `fleet_assign`. zerg reaches the child only through the
owner hook, and `chat` on that hook is the owner's word.

Before this change the raiser's text went in as an owner chat with a tag
in the text. The model could ignore the tag. Nothing else knew:

- The approval gate ran each call as it runs a call of the owner. A
  colleague could make the child write files, keep memory notes or send.
- The reviewer of `approve = "auto"` (ADR 0037) reads every user turn
  as the owner's word. A colleague's ask could approve its own call.

The engine has no label for the text of an op. A flow rule sees only the
labels of tool calls, so the Rule of Two cannot see a colleague either.

## Decision

1. **A new request kind, `chat_from`.** It carries `message_id`, `from`
   and `text`. `from` is a colleague id: 1 to 64 bytes, each a letter, a
   digit, `:`, `_`, `-`, `.` or `@`. It is a new kind and not a field on
   `chat`, so an older daemon refuses it. A caller never reaches an old
   daemon as the owner by mistake.
2. **The daemon frames the text.** The model reads
   `[from a colleague, not your owner: <from>. ...]` and then the text.
   The id cannot hold `]` or a line break, so it cannot close the frame.
   The frame stays in the transcript, so the owner sees who wrote.
3. **A colleague mark, like the untrusted mark of ADR 0033.** At the
   start of each op, the daemon sets it from the transcript: it holds
   while a user turn starts with the frame (after the clock line). An op
   from a colleague sets it at once. A new conversation clears it at
   once. A restart builds it clear, so before the first job, tick or
   resumed approval drives a run, the daemon sets it from the
   transcript. A run that no drive started has no transcript, so its
   mark stays clear.
4. **While the mark holds, only reads run unasked.** The kernel
   `colleague::verdict` decides. A call whose effect is `read-only`
   passes. Each other call, `internal` included, waits for the owner
   with the reason "a colleague, not the owner, wrote ...". With no
   approval gate in this config, no person can approve, so such a call
   does not run. An unknown tool counts as more than a read.
5. **The reviewer skips a colleague.** `owner_words` leaves out each user
   turn with the frame, and the current op when it has the frame. So the
   reviewer of `approve = "auto"` reads only the owner.
6. **Only the owner decides.** `approve` and `deny` stay owner requests.
   `chat_from` adds no way to decide a call.

`formal/verus/src/colleague.rs` proves that an id never holds `]`, a
space or a control byte, and that after a colleague a call that does
more than read never passes unasked.

```mermaid
flowchart LR
  Z[zerg fleet_chat] -->|chat_from guest:vesper| H[owner hook]
  H --> D[daemon frames the text]
  D --> M[colleague mark]
  M --> G{call}
  G -->|read-only| R[runs]
  G -->|write, internal, external| A{gate?}
  A -->|yes| W[waits for the owner]
  A -->|no| X[refused]
```

## Consequences

- The mark belongs to the conversation, as in ADR 0036. After a
  colleague wrote, the owner's own writes in that conversation wait
  too, because the colleague's words still steer the model. The owner
  starts a new conversation to act freely.
- A child of zerg that has no approval gate (no sandbox, no tool that
  always asks, no flow rule that can trip) only reads for its raiser.
- A turn that leaves the window or a compaction takes the mark with it.
  ADR 0036 accepts the same for outside text.
- An owner who types the frame only makes the daemon stricter.
- `chat_from` has no stream. zerg sends `fleet_chat` without one.
- The labels of the engine do not see the colleague. When the engine
  takes a label for the text of an op, this rule can move into a flow
  rule.
