---
status: done
---

The thinking replay binds what the signature binds: the turn key of a
Claude turn hashes the tools and the model, a fallback answer keeps no
thinking to replay, and a turn replays only after the exact messages it
followed. A turn file that cannot be written no longer fails the call,
the memory keeps the newest 1024 turns and the turn directory drops files
older than a week
([ADR: the turn key binds the tools and the model](../adr/the-turn-key-binds-tools-and-model.md)).
