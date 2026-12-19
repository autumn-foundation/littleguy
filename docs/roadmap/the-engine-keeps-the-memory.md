---
status: planned
---

The engine stores keep the memory blocks, the episode log and the
transcripts, and `littleguy-stores` drops its own memory and episode
store. The rows of the old tables import once, as F1 did for `memory.db`.
It waits for two engine pieces: a SQLite store that opens on a replicated
file with the checkpoint off (autumn-harvest #3160), and a call that
changes the limit of a block in a stored scope, with a public import
(autumn-harvest #3161)
([ADR 0005](../adr/0005-memory-and-consolidation.md)).
