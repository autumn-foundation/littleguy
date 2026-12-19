---
status: done
---

Memory is an entity graph: a keyed fact links its subject and objects as
Entity nodes, and an episode links the entities it names. `recall` follows
these edges one hop from its best facts, `connect` finds a path of facts
between two entities, and `memory_health` counts entities and relations
([ADR: memory is an entity graph](../adr/memory-is-an-entity-graph.md))
