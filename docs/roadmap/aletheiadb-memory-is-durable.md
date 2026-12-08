---
status: done
pr: 236
---

The AletheiaDB memory is durable: with `[durability]`, the memory
directory lives on a `DatabaseFleet` of `AletheiaDbEngine`, ships as
generations under `<prefix>/tenants/<owner>/memory/` and comes back on a
new disk. AletheiaDB is the default memory with durability too
([ADR](../adr/aletheiadb-memory-is-durable.md))
