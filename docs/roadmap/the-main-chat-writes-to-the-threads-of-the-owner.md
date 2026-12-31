---
status: done
---

The main chat passes a message on to the side threads that the owner opened,
when the owner asks for it. `threads` lists them with their project. A
heartbeat still writes to none of them
([ADR](../adr/the-main-chat-writes-to-the-threads-of-the-owner.md)).
