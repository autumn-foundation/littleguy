---
status: done
---

A memory store that does not open no longer stops `lg serve`: the daemon
serves with the memory off, writes nothing in its place, leaves the
directory as it is, and the memory health says why
([ADR: a memory that does not open](../adr/a-memory-that-does-not-open.md)).
