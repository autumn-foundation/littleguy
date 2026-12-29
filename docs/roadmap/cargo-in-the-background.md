---
status: done
---

A `cargo` build, test or lint in a project starts as a background job by
itself. The turn goes on, and the assistant wakes at the end, also after a
restart of `lg`
([ADR: Background jobs](../adr/background-jobs.md), amendment "cargo runs in
the background").
