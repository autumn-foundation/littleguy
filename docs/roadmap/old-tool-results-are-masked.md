---
status: idea
---

Old tool results are masked: the tool results of an earlier op leave the
window as a short placeholder at the start of the next op, so a long
conversation costs less and rots less. The mask moves only at an op
boundary, so the cache holds inside an op. It needs the engine, which
keeps the history
([ADR: a frozen prefix for the cache](../adr/a-frozen-prefix-for-the-cache.md))
