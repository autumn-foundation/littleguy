---
status: done
---

`explore` gets an `audit` view. Polygraph checks each `ENDS`,
`REPLACES` and `CONTRADICTS` edge of the memory, and flags one whose
two entries share little meaning. A flag that a `memory` edit can fix
carries that edit, and `duplicates` suggests which of two facts to drop.
The assistant sends a suggestion with the `memory` tool, so the held
writes apply to it ([ADR: audit the ends](../adr/audit-the-ends.md)).
