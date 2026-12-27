---
status: done
---

An edit and an episode find their nodes through property indexes of
AletheiaDB 0.6, so a memory does not get slower as it ages. The check for
missing vectors streams the nodes and copies only the ones that wait
([ADR: the memory indexes its lookup keys](../adr/the-memory-indexes-its-lookup-keys.md)).
