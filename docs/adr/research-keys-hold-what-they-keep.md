# ADR: Research keys hold what they keep

## Status

Accepted, 2026-12-15. Issue #149, from the Snag session of issue #150.

## Context

After each op, the daemon reads the transcript and keeps each sweep
finding and each first page window (ADR 0050, option C). It found each
result by its call id. The store keyed each item by the scope, the call
id and the label of a finding.

A provider can use a call id again (issue #139, issue #149).
Then two defects occur, and neither shows an error:

- **In a later op.** A page, or a finding with the label of an old
  finding, has the key of the old item. The store finds the key and does
  not write the new item.
- **In one op.** The result map keeps only the last result of the id.
  The first call gets the second result, and its own result is lost.

The transcript has no run id and no round number. Compaction and
`lg new` change the positions of the messages.

## Decision

- **A result answers a call of its round.** A round is one assistant
  message and the results that follow it, up to the next assistant
  message. The engine writes the results in call order. In a round, the
  k-th result with an id answers the k-th call with that id
  (`littleguy_core::call_answer`). A call with no result does not take
  the result of a later round.
- **A proof.** `formal/verus/src/call_answer.rs` proves that a result
  answers only a call with its id, and that no call has two results. It
  also proves that a result with a call that waits for it gets a call,
  and that the calls of one id answer in order.
- **The key holds a digest.** The key is the scope, the call id and the
  FNV-1a digest of the fields of the node. A finding has its label,
  source, instruction and answer. A page has its URL and its kept start.
  Each field starts with its length, so two lists of fields never give
  the same input.
- **The store reads the key from the fields.** The held keys come from
  the fields of each node, not from the stored `key` property. So a
  node that an older build kept is still held, and an upgrade keeps
  nothing twice. A node still keeps its `key` property, but the store
  does not read it.
- **A finding names its sweep.** The harvest gives each sweep call a
  digest of its call id, its arguments and its result. Each finding
  keeps it in the `sweep` property. A second read of the window gives
  the same digest. The digest is not in the key, so old nodes stay held.
- **The support pass groups by sweep.** A group is the call id, the
  sweep digest and the instruction. So two sweeps with one call id get
  two contradiction requests, and a pair marks the findings of its own
  sweep.

## Consequences

- A reused call id loses no research, in one op or across ops.
- Two calls that keep the same text under the same call id keep one
  node. They hold the same research, so nothing is lost.
- A finding that an older build kept has no sweep digest. The support
  pass groups it by call id and instruction, as before.
- Two sweeps that keep the same finding text under one call id keep one
  node, with the digest of the first sweep.
- An older build that hit the bug in one op kept a finding with the
  wrong instruction. That node stays. The next read adds the correct
  findings beside it.
- Other modules still match a result to its call by the bare id: recap,
  history, the ATIF export, task skills and masking. They are out of
  scope here, as the next Snag charter of issue #150 proposes.
