---
status: done
---

An editor thread outlives a restart: `lg acp` offers `session/load`.
After Zed or `lg serve` restarts, Zed reopens the last thread, the
bridge shows its turns again, and the next message goes on in the same
conversation. A thread that ran `/new` itself and went on reopens too. A
thread that a `/new` left behind says to start a new one. The `acp-load` cargo feature, a Verus-proved kernel in
`littleguy-acp::load`, issues #494, #516 and #517
([ADR: an editor thread outlives a restart](../adr/an-editor-thread-outlives-a-restart.md)).
