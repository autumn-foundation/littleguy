# Repair a split memory

Accepted. See [the roadmap](../roadmap/repair-a-split-memory.md) and
[the original rebuild](a-scope-that-does-not-decode.md).

An older engine could change a stored string. The scope name, the
blocks and the facts can all change together. A later edit then creates
a second scope with the right name. Replacing it loses newer edits.
Rebuilding from the damaged live keys also loses the flow labels.

## Contract

Use a private, offline snapshot of a single tenant. The operator names
the intended scope and the damaged node. Open only a disposable copy.
Require one readable scope and one broken scope. The latter must have
one historical block list under the intended name. For each live
damaged fact require one matching historical version of the same node
with the same creation time, a consistent live key, and valid labels.
Refuse an ended version. Ignore facts already ended. Refuse overlaps,
a later removal of the entry, orphan metadata and capacity overflow.

Let an entry be its block name, exact text and set of flow labels.
Check a one-to-one correspondence between the old entries and those
historical facts, and separately between the current entries and
current live facts. The two sets of block and text pairs must be
disjoint. Thus concatenating the lists in time order preserves each
entry once and preserves every label. Retain both sets of writer keys.
Keep the current descriptions, limits and edit sequence.

Write the merged blocks and the recovered fact properties in one
transaction. Keep the fact ids, embeddings and edges. Retire the
damaged scope. Reopen and check the merged block list and live facts
before keeping the copy. A refusal leaves the input untouched.
Never promote a copy or change an alert automatically. A human must
review the result for stale or conflicting memories before use.

## Operator procedure

Use the same release and settings as the memory. Take a checkpoint and
obtain a consistent offline copy of the tenant's AletheiaDB directory.
Keep it on the same private host. A live file copy can miss committed
writes. Do not use a live path, a replica bucket or a fleet root.

The example below uses a synthetic scope and node. Read the damaged id
from the resize error. Use the original scope name from the intact
memory. Use the configured vector dimensions and history limit.

```sh
cargo run --locked -p littleguy-stores --features aletheia --example repair_memory -- \
  /private/snapshot --scope agent:assistant/example --damaged 42 \
  --dimensions 1536 --history 10000
```

The default run checks a temporary copy and discards it. Repeat with
`--keep` to retain a verified candidate under a new sibling directory.
The output gives the entry count and path. Limit access to the owner.
A mismatch stops the run. Do not edit the labels to force a match.

Before any cutover, check the candidate with an isolated local lg and
review the entries for conflicts. Keep the original snapshot. If the
agent wrote again, start with a new snapshot. The tool does not change
fleet ownership, replica state or live files. After an approved restore,
verify a fresh open, recall and a deep memory check. A warning alone
does not clear a standing Zerg alert.
