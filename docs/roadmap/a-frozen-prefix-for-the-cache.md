---
status: done
---

A frozen prefix for the cache: the Claude adapter sends the system
prompt in two blocks, Tier 0 with a cache breakpoint and the memory
snapshot after it, so a memory edit no longer misses the cache for the
tools, the profile, the system text and the skills
([ADR: a frozen prefix for the cache](../adr/a-frozen-prefix-for-the-cache.md))
