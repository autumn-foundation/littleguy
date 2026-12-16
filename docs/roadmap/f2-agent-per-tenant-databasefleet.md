---
id: F2
status: done
pr: 133
---

An agent per tenant on `DatabaseFleet`: one `lg serve` serves many
owners, the runtime in `<owner>.harvest.db` ([ADR
0048](../adr/0048-an-agent-per-tenant-on-a-database-fleet.md)). The
plugin driver per tenant waits on the engine asks of ADR 0048.
One `lg serve` now serves one owner ([ADR](../adr/durability.md)).
