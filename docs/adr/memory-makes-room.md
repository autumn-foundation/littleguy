# ADR: Memory makes room

## Status

Accepted, 2026-12-08. Amended 2026-12-15: the size of the owner binds.
Amended 2026-12-16: a twin that leaves is recorded (issue 229).
Amended 2026-12-28: a clean-up waits while its last edits wait for the
owner.

## Context

A memory block only grows. Each consolidation pass adds one entry for
each fact (ADR 0005), and the `memory` tool adds entries. When a block
is full, the store refuses the edit. The pass counts the fact as
refused, and its episodes stay pending. The assistant cannot note a new
fact. The owner sets the size of each block (`[memory] memory_chars`),
with no cap, so a block can also grow past what the context of the
model holds.

On 2026-11-14 the assistant filled its 2,200-character block to 95% in
about a day.

Some facts bind the design:

- A tick gets the `memory` tool only when its arm sets
  `allow_memory_writes`. The engine keeps the flag only when the profile
  heartbeat sets it too (`AgentHeartbeat::narrowed`). It is off by
  default, because a tick can read untrusted data. `[compaction]` sets
  it on each tick, because the same flag keeps the progress notes of a
  tick (ADR 0043).
- `write_note` is `Internal` (ADR 0029), so a tick may write a note. The
  workspace files are not: a tick saves no file unless `[tools]
  tick_writes` allows it.
- A run that reads the blocks takes the flow labels of each entry. An
  entry that the run adds or replaces takes the labels of the run. So a
  merge in the run keeps the labels of each entry that it merges.
- A note keeps no flow labels.

## Decision

- **A clean-up rewrites a full block.** It is a reflection tick (ADR
  0022) with a clean-up prompt. Its arm sets `allow_memory_writes`. The
  profile heartbeat sets the flag when the clean-up is on, so the engine
  keeps it. Each other arm sets the flag only with `[compaction]`, as
  before. The prompt names each block that needs room, its size, and
  why. It tells the assistant to shorten long entries to one line, merge
  duplicates, and move detail into a note. A short entry frees room, so
  a merge then fits. When the block refuses the merged text, the
  assistant removes the other entries first. It asks for 70% of the size
  at most, and 70% of a tenth of a known context at most.
- **A block needs room** when one of these is true:
  - a pass refused a fact because the block is full;
  - the block holds 90% of its size or more;
  - the block holds more than the size that the owner set;
  - the block holds more than a tenth of the context of the model. The
    context is the request cap (`max_request_bytes`, 2 MiB by default).
    When `[model] name` names a model with a known window, the context
    is the smaller of the cap and four characters for each token.

  An empty block never needs room. `formal/verus/src/memory_room.rs`
  proves the rule.
- **The size of the owner binds.** A resize never removes an entry. So
  when the owner makes a block smaller, the store keeps the block at the
  characters that its entries use. The clean-up uses the size of the
  owner when it is smaller than the stored size (`owner_limit`). It aims
  for 70% of that size (`owner_target`). When a clean-up frees room, the
  next look shrinks the block toward the size of the owner, never below
  its entries. The look waits for the resize, also on AletheiaDB. It
  writes the sizes only when a block can shrink. A reload writes them
  too. A failed resize only logs, and the next look tries again. With
  `cleanup = false`, a smaller block shrinks only at a reload.
- **Detail moves into a note**, not into a workspace file. A read-only
  run may write a note, so the clean-up needs no attended step. A note
  keeps no flow labels, so the prompt asks for no move when an entry of
  the block has labels. Then the assistant only merges and shortens.
- **A clean-up runs once for each state.** The daemon looks once a
  minute, as for a reflection. The key is a digest of the entries of the
  blocks, of the sizes that the owner set, and of the passes that
  refused a fact. So a new size from the owner is a new state. A later
  resize of the store is not. Once the tick ran, `memory.db` keeps the
  key in `sent_reports`, so a restart never cleans up twice. A restart
  before the tick plans the clean-up again. The daemon also keeps the
  key of the same blocks with no refused pass. So a clean-up that frees
  no room runs again only after the next refused pass.
- **A clean-up waits for a planned reflection.** When a pass is new,
  the reflection and the clean-up share one tick and one prompt. A
  clean-up that waits for its tick stays in the plan of a new pass and
  over a config reload, until its tick runs.
- **A clean-up waits for the owner.** A clean-up tick runs in the
  conversation of the assistant. When that conversation read outside text,
  each edit of a clean entry is held (ADR `outside-text-is-held-apart`).
  The block then stays full, and each new entry is a new state. Before
  2026-12-28, each such state got another clean-up. It asked for the same
  room in other words, and the owner got a new list each time. On that day
  one agent held 20 edits from two clean-ups. Now a block gets no clean-up
  while an edit of the `memory` tool that changes one of its entries waits
  for the owner. A held add does not count, because it frees no room. A
  held edit whose entry left the block does not count, because it can never
  apply. Once the owner decides on each edit, or the edits expire after 30
  days, the next state of the block gets a clean-up again. Other blocks do
  not wait.
- **Each entry that leaves a block is recorded.** A wrapper of the
  memory store records the entry before a remove or a replace changes
  it. It keeps the block, the text, the flow labels, the new text of a
  replace, the edit key and the time, in the table `memory_left`. One
  edit takes out one entry at most, so the edit key makes the record
  once. A block can hold two copies of one text (a twin). So the wrapper
  counts the copies of each entry, before and after the edit. When an
  entry has fewer copies after the edit, it left the block. This is true
  also when a twin stays. A failed edit leaves no record. A new record
  goes when the block holds at least as many copies of its entry as
  before. Then a replay took nothing out. The
  record covers each writer: the clean-up, the pass and the assistant.
- **The record is on in each build with the feature**, also with
  `cleanup = false`.
- **The owner reads the record** on the Memory tab of the Workspace
  page. The model has no tool that reads it. So a labelled entry never
  reaches a run without its labels.
- `[memory] cleanup = true` turns the clean-up on. It is on by default,
  and it needs memory on. The `memory-cleanup` feature builds it, and it
  needs `reflection`. A build without the feature logs that it ignores
  the key, and starts. `cleanup` is a key, not a section, as `reflect`
  is.

```mermaid
sequenceDiagram
  participant P as consolidation pass
  participant D as daemon tick
  participant A as assistant (clean-up tick)
  participant S as memory store
  participant L as memory_left
  P->>S: add a fact
  S-->>P: refused: the block is full
  D->>S: load the blocks
  D->>D: needs room? key new?
  D->>A: plan one clean-up tick
  A->>S: replace and remove entries
  S->>L: record each entry that leaves
  D->>S: resize the blocks to the sizes of the owner
  P->>S: the next pass adds the fact
```

## Consequences

- A full block makes room, and the next pass keeps its facts.
- The owner sees each fact that left a block, with its labels.
- A full block with held edits stays full until the owner decides. A
  refused fact is not lost, because its episodes stay pending. The hold
  stands: a page cannot end a clean entry through a clean-up.
- A clean-up costs one model call for each state that needs room.
- A clean-up tick can read untrusted data, and it writes the memory. Each
  entry that it writes takes the flow labels of its run, so a later run
  that reads the entry takes them too. Flow labels exist only when a
  flow rule is on (ADR 0009). With no rule, an entry from a tick that
  read a web page carries no label.
- The prompt is the only guard against detail with labels in a note.
  The daemon reads the labels when it plans the tick, and an entry with
  labels can arrive before the tick runs. A note keeps no labels (ADR
  0029), so `write_note` should refuse a run with labels. That is a
  change for a later ADR.
- A crash after the record and before the edit leaves a record of an
  entry that is still in the block. The engine retries the edit with the
  same key. A retry that fails forgets the record.
- A concurrent edit between the record and the edit can make the record
  name another entry. The assistant runs one op at a time, so only a
  pass can overlap.
- The Memory tab can show a record of a text that is still in the block,
  when a twin of it stays.
- The table grows with each edit that takes out an entry. The page
  shows the newest 200.
- The key holds the sizes from 2026-12-15. A block that needs room, and
  that had a clean-up before, gets one more clean-up after the upgrade.
  Each new size from the owner also gets one, while the block needs
  room.
