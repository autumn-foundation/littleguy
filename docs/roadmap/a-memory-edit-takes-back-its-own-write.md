---
status: done
---

A memory edit takes back its own write: under `[reversibility] mode =
"enforce"`, the `memory` tool edits with no ask, and the card of a later
call that waits offers its undo. The undo takes out an added entry, and
puts a replaced or a removed one back at its place with its labels. Both
memory stores keep the key of each edit, so an undo runs once, and no undo
brings back what a clear erased ([ADR: a memory edit takes back its own
write](../adr/a-memory-edit-takes-back-its-own-write.md), issue #658)
