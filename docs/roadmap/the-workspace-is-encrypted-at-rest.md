---
status: done
---

The workspace is encrypted at rest. With `LG_SAN_MATEO_KEY`, a data key
sealed in `house-keys.json` encrypts each snapshot in `workspace/`. A
plain snapshot from before still loads, and the first file tool that reads
it encrypts it. A ring rotation changes no snapshot. Issue #514
([ADR: The workspace is encrypted at rest](../adr/the-workspace-is-encrypted-at-rest.md)).
