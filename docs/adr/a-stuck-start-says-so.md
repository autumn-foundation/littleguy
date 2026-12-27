# ADR: A stuck start says so

## Status

Accepted, 2026-12-27. Roadmap entry
[a-stuck-start-says-so](../roadmap/a-stuck-start-says-so.md).

## Context

`lg serve` answers its hooks before the daemon starts (ADR
[memory moves to new embeddings](memory-moves-to-new-embeddings.md)). A
start that never ended gave the answer "lg is starting" for hours. The log
did not name the part that hung. The start also held the Sprite awake.

## Decision

- **Each step of a start has a name.** The log gives it when the step
  begins. The 503 of a hook gives it with its age, so the pages of zerg
  show it with no change there.
- **A long step warns** after 1, 5 and 20 minutes.
- **The open of the memory ends after 20 minutes.** lg then serves with the
  memory off and says why (ADR
  [a memory that does not open](a-memory-that-does-not-open.md)).
- **Any other step ends after 40 minutes.** lg logs an error, answers with
  the reason for 30 seconds, and stops. Its service starts it again.
- **A move of the memory has no limit.** It can take hours, and it reports
  its progress. The limits count from the last time that a move ran, so the
  open after it has its whole time. Only the step that opens the memory
  asks for a move: one that failed leaves its journal, and that must not
  keep a later step alive.

A thread watches the steps, not a task. A step can block each thread of
the runtime. The stop is an exit of the process, because the runtime waits
for a blocked thread.

## Consequences

- A hang costs at most 20 or 40 minutes, and then it has a name.
- The thread of a stuck open runs on until the next restart, because
  nothing can stop it. It can use one core for that time.
- A step that hangs at each start restarts lg each 40 minutes. The Sprite
  stays awake for it, and the health check of zerg shows the failed starts.
