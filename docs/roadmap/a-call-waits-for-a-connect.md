---
status: done
---

A call to `api_get`, `api_send` or a Google tool with no connection of
the owner waits for a connect, and goes on after it. The owner gets a
fresh connect link, and the daemon sees the new connection by itself
([ADR: a call waits for a connect](../adr/a-call-waits-for-a-connect.md)).
