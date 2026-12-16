# ADR: A scope that does not decode

## Status

Accepted, 2026-12-16. Roadmap entry
[a-scope-that-does-not-decode](../roadmap/a-scope-that-does-not-decode.md).
Issue 239: at each start, the resize of the memory blocks of Mark's
Sprite failed, and each edit of one scope failed too.

## Context

Each `MemoryScope` node keeps its blocks as one JSON string. AletheiaDB
0.4.0 can give back another string for a stored property
(AletheiaDB#4021). Then the blocks do not decode. AletheiaDB#4022 fixes
the engine, but no release has the fix yet.

Each entry of a block also has a `Fact` node. The fact keeps the block,
the text and the flow labels of the entry. A remove ends the fact, and a
clear retracts it. So the live facts of a scope hold the same entries as
its blocks.

## Decision

- **Rebuild from the live facts.** When the blocks of a scope do not
  decode, a read makes them again from its live facts, oldest fact
  first. The config gives the description and the size of each block.
- **Never shrink below the entries.** A rebuilt block takes its
  configured size, or the size that its entries use when that is more.
  The kernel `scope_rebuild::limit` does this, and Verus proves it.
- **Keep each flow label.** A fact whose labels do not decode stops the
  rebuild. The edit then fails with a decode error, as before. A lost
  label could let outside text pass as clean.
- **Write the repair at start.** `set_limits` runs at each start and
  writes the rebuilt blocks. An edit of the scope also writes them.
- **Log the head of the bad value.** The log shows the scope, the node
  and the first 16 bytes of the value, to help the engine report.

## Consequences

- Edits of a scope work again with no action of the owner.
- A replace adds its new fact last. So after a rebuild, a replaced entry
  can move to the end of its block.
- A fact whose own text the engine changed comes back with that text.
  The rebuild cannot see it.
- Remove `crates/littleguy-stores/src/aletheia/rebuild.rs` when the
  engine keeps each stored string.
