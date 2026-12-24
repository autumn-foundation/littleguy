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
- **Check each fact.** The block and the text of a fact must give its
  `live` key again. If they do not, the engine changed them too, and the
  rebuild stops.
- **Keep each flow label.** A fact whose labels are missing or do not
  decode stops the rebuild. A lost label can let outside text pass as
  clean. When the rebuild stops, the edit fails with a decode error, as
  before.
- **Rebuild a value that is not a string.** Each write stores the blocks
  as a string. So any other value is a bad value too.
- **Write the repair at start.** `set_limits` runs at each start and
  writes the rebuilt blocks. An edit of the scope also writes them.
- **Log the head of the bad value.** The log shows the scope, the node
  and the first 16 bytes of the value, to help the engine report.

## Consequences

- Edits of a scope work again with no action of the owner.
- A replace, or a new label on an entry, adds a new fact last. So after
  a rebuild, such an entry can move to the end of its block.
- A block that the config does not have gets the size that its entries
  use. So an add to it fails until the config names it again.
- Each load of a broken scope rebuilds it and logs a warning. The repair
  lands at the next start or the next edit.
- The engine can swap the labels of a fact for other labels that
  decode. The rebuild cannot see that.
- Remove `crates/littleguy-stores/src/aletheia/rebuild.rs` when the
  engine keeps each stored string.

## Amended 2026-12-24

AletheiaDB 0.5.0 keeps each stored string (AletheiaDB#4022). The rebuild
stays for one more step: 0.5.0 opens a directory that 0.4.0 wrote, and
that directory can hold a changed string already. The first start on 0.5.0
writes the repair. Remove the rebuild when each memory made that start.
