---
id: F1
status: done
pr: 19
---

`[fleet]`: the memory, the episodes and the approvals in a tenant
database, replicated by autumn-web to a directory or an S3-compatible
store, and restored on a new volume.
The section is now `[durability]` ([ADR](../adr/durability.md)).
