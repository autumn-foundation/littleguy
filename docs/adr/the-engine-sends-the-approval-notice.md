# ADR: The engine sends the approval notice

## Status

Accepted, 2026-12-17. It changes the claim step of
[ADR 0008](0008-sandbox-and-approvals.md) and the advance records of
[ADR 0009](0009-mcp-and-flow-rules.md).

## Context

autumn-harvest-agent 0.10 did not show the call of a wait (autumn-harvest
#2603). So the gate recorded each call that could wait, with its
arguments, before the wait. After each drive, the daemon claimed the
newest unclaimed record of the call id of the wait.

The claim had costs:

- The gate wrote a row for each watched call, also for a call that never
  waited.
- A row that did not save denied the call.
- A model that used a call id again needed extra rules.

autumn-harvest-agent 0.12 sends one `ApprovalNotice` before a gated call
waits, through `Delivery::notify_approval`. The notice holds the signal,
the tool, the arguments, the reason and a key that is unique to the wait.
A retry of the notice activity keeps the key.

## Decision

- `Notices` is the delivery of the assistant. It keeps each notice as a
  record, keyed by the notice key. It also sends the brief.
- The gate only decides. It writes no record.
- A record keeps the run of its wait. Each op is its own run.
- After each drive, `settle` finds the open record of the wait by its
  signal and its run, and sets the requester. The reviewer then decides,
  and the approver gets the direct message, as before (ADR 0037). Each
  other open record closes, and its answer goes to its requester.
- A new notice takes its signal from older records. An open record that
  loses its signal stays open, so its requester still gets an answer.
  Nobody can decide it.
- A wait with no notice gets a placeholder record that can only be
  denied. The engine sends no notice for an old history, for a notice over
  its cap, or when the delivery fails.
- When the engine cuts the arguments, the record keeps the mark. Such a
  call can only be denied, so nobody approves a call that they cannot
  read. The reviewer does not see it, and the direct message has only the
  deny button.
- Store version 34 adds the `notice`, `execution` and `truncated`
  columns. It deletes the records that no wait claimed, and drops the
  `call_id` column.

## Consequences

- Each wait has one record. A call that does not wait has none.
- A wait that started before the upgrade, and that no settle claimed,
  becomes a placeholder. A person can only deny it.
- A flow-rule wait shows the reason of the engine, which names the labels
  that the call completes.
- An approval still sends the recorded arguments as an edit.
- The records, the direct message, the requester and the held messages
  stay in littleguy. The engine notice has no requester, and the SQLite
  runtime of the engine has no list of pending approvals.
