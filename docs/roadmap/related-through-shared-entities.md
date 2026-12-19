---
status: done
---

`explore` gets a `related` view. Prophet ranks the entities that share
neighbours with one entity in the facts, but no fact with it, on a copy
of the entity graph that the current clean facts draw. Each row names
the shared neighbours and the facts that bridge them. A hub is no path
and never a row
([ADR: related through shared entities](../adr/related-through-shared-entities.md)).
