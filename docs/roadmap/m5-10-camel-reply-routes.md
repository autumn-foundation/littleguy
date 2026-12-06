---
id: M5.10
status: done
---

Camel reply routes: `reply = { timeout_secs, actions }` on a `direct:`
route, the reply kept by message id, a read-only run by default, a
reload in place ([ADR 0054](../adr/0054-camel-request-and-reply.md)). A
network caller is later work
