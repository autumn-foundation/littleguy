---
status: done
---

A tick shows the tools of a chat: with no `[compaction]`, a heartbeat,
follow-up or reflection tick gets the definition of the engine memory
tool first, as a chat does, so the two share the cache of the tools and
Tier 0. The tool still does not run in a tick, and the tick writes no
memory. The MCP tools of each server go in name order, so a server that
reorders its list keeps the cache at a restart
([ADR: a tick shows the tools of a chat](../adr/a-tick-shows-the-chat-tools.md)).
