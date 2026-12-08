---
status: done
pr: 233
---

Durability, not a fleet: the feature `fleet` and the section `[fleet]`
become `durability`. The tenant database and the runtime still ship to a
replica, come back on a new disk and fence a move of zerg. One `lg serve`
serves one owner: `tenants` and `lg --tenant` go
([ADR](../adr/durability.md))
