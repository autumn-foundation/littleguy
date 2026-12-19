---
status: done
---

The Claude adapter marks the opening of each op, so the next op reads the
conversation through the opening of the previous one for the prefix
lifetime, an hour by default. A request inside an op marks where the
previous request ended, past the lookback of 20 blocks. A one-shot
request, such as the reviewer or the consolidation pass, carries the
Tier 0 mark alone
([ADR: the conversation is cached across messages](../adr/the-conversation-is-cached-across-messages.md)).
