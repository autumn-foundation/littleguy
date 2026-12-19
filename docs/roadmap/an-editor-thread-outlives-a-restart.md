---
status: done
---

An editor thread outlives a restart: `lg acp` offers `session/load`.
After Zed or `lg serve` restarts, Zed reopens the last thread, the
bridge shows its turns again, and the next message goes on in the same
conversation. A thread whose conversation `/new` ended says to start a
new one. The `acp-load` cargo feature, a Verus-proved kernel in
`littleguy-acp::load`, issue #494
([ADR: an editor thread outlives a restart](../adr/an-editor-thread-outlives-a-restart.md)).
