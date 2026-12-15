# ADR: The content keys the research

## Status

Accepted, 2026-12-15. It fixes issue #149 and changes the research key of
ADR 0050, option C.

## Context

After each op, each tick, each approval and before each clear, the daemon
reads the whole window. It keeps each answered `sweep` row as a `Finding`
and the first window of each `web_fetch` as a `Page`. The store wrote an
item once, by its key: the scope, the tool call id and, for a finding,
the label.

A provider can use one call id again in a later response. Then two faults
lost research and gave no warning:

- **Across ops.** A later sweep with an old call id and label had the key
  of the earlier one. The store found that key and wrote nothing.
- **Within one op.** `harvest::learned` found each result by call id. Two
  calls with one id both got the last result. So the earlier call lost
  its result.

ADR 0008 says that the daemon must work correctly when a model uses a call
id again. Issue #139 fixed the same fault in the tools, with the run and
the round in the key (`littleguy_core::call_key`). The transcript carries
no run id, no round and no op id. So the harvest cannot use that key.

## Options

- **The op id and the position in the transcript.** Compaction moves each
  position, and a clear starts again at 0. So the key changes for kept
  research, and it repeats after a clear. Refused.
- **The run and the round from the engine.** Engine 0.11 does not put them
  in the transcript. Refused until the engine does.
- **A mark of how far the harvest read.** Compaction and a clear move the
  mark too. Refused.
- **A digest of what the item keeps.** It does not change when the window
  compacts, clears or loads again. Two calls with one id and new content
  get two keys. Chosen.

## Decision

- **A result answers the oldest open call of its id in its round.** The
  engine answers the calls of a round in call order, before the next
  round starts. So each call gets the result that follows it. A new
  assistant message closes each call of the round before it. A result
  with no open call answers nothing.
- **The key holds a digest.** The key is the scope, the call id, the label
  of a finding and a digest. The digest is the 64-bit FNV-1a hash of the
  node kind and of what the node keeps. For a finding, that is the label,
  the source, the instruction, the answer and the digest of the answer
  text of the whole sweep. For a page, it is the URL and the start of the
  text, at most 8 000 characters. FNV-1a gives the same digest in each
  build.
- **A finding belongs to one sweep.** Two sweeps with one call id can give
  one row the same answer. The sweep digest gives that row a key for each
  sweep. So the support pass reads the row with the rows of each sweep.
- **An old node stays held.** A node from before this change has no
  `digest` property and no sweep digest. The store makes its old key again
  from its properties: the digest without the sweep. A new item is held
  when the store holds its key or its old key. So an upgrade writes no
  second copy of the research in the window.
- **A keep looks again before it writes.** Two keeps can run at once, for
  example an op and a clear right after it. Each keep reads the held keys
  again under the writer lock, so it writes each item once.
- **The support pass compares the rows of one sweep.** The rows of one
  sweep share the call id, the instruction and the sweep digest, and each
  label comes once. So the pass groups the findings by these three, and a
  label that comes again starts the next sweep. An old finding has no
  sweep digest, and the label rule tells its sweeps apart. The pass does
  not compare two sweeps that use one call id.

## Consequences

- A provider that uses a call id again loses no research.
- Two calls with one id and the same content keep one item. They hold the
  same research, so nothing is lost. A row with the same answer in two
  different sweeps keeps one item for each sweep.
- Each op makes the key of each old node again from its properties. The
  store reads each node of the scope already, so the cost is small. New
  nodes use the stored key.
- An old store can hold a bad finding from the within-one-op fault: the
  answer of one sweep with the instruction of the other. It stays. If the
  window still holds both sweeps, the store also keeps the two correct
  findings.
- `finding_source_page` takes the finding, not its call id and label,
  because these two no longer find one finding. It finds only a finding
  with the new key.
