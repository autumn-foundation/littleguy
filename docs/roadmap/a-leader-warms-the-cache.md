---
status: done
---

A leader warms the cache: with a research `concurrency` over 1, the first
call of a wave of source runs goes alone, and the others wait until it
answers, 120 seconds at most. They then read the shared tools and system
prompt from the cache, so a wave pays one cache write, not one per run.
`warm_first = false` turns it off
([ADR: a leader warms the cache](../adr/a-leader-warms-the-cache.md)).
