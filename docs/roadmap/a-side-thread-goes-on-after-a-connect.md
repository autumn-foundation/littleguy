---
status: done
pr: 794
---

A side thread goes on after a connect: a call of a thread that waits for an
account goes on by itself a second after the owner connects it, as in the
main chat. It waits for no turn of the main chat, and a restart forgets nothing
([ADR](../adr/a-side-thread-goes-on-after-a-connect.md)).
