---
status: done
---

A replace, then a restart or a crash, no longer breaks `lg memory`. The
open recounts the version counters of the memory when a replay of its log
made them disagree (issue #228,
[ADR: the memory recounts after a replay](../adr/the-memory-recounts-after-a-replay.md)).
