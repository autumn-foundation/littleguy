---
status: done
---

`lg serve` measures each Rust build folder and cargo cache, removes builds
unused for a week, and removes the oldest builds when the disk runs low,
never one that cargo holds. `lg disk` and the zerg agent page show it
([ADR: old builds leave the disk](../adr/old-builds-leave-the-disk.md))
