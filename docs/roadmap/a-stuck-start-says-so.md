---
status: done
---

A start of `lg serve` that hangs names its step in the log and in the
answer of the hooks, and ends after a limit: a stuck memory goes off, and
any other stuck step restarts lg
([ADR: a stuck start says so](../adr/a-stuck-start-says-so.md)). The cause
of the first hang is gone too: lg mends a memory history with versions that
name themselves before AletheiaDB reads it
([ADR: a looped history mends at open](../adr/a-looped-history-mends-at-open.md))
