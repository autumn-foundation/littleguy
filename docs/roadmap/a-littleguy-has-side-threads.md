---
status: done
---

A littleguy has side threads: the owner opens more conversations beside the
main chat, on the Chat page or with `lg threads new` and `lg chat --thread`.
They run at the same time, share the memory and the config, and start with a
copy of the files. Each one waits for its own approvals. No thread runs
between its turns, and there is no second daemon ([ADR: a littleguy has side
threads](../adr/a-littleguy-has-side-threads.md))
