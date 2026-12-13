---
status: done
---

The memory snapshot leaves the system prompt of the Claude adapter for a
system message right after the message that opened the op, on each model
that takes one. A memory edit or the read-only head of a tick then keeps
the cache of the conversation before the opening, and the system prompt
holds Tier 0 alone
([ADR: the memory snapshot follows the message](../adr/the-memory-snapshot-follows-the-message.md)).
