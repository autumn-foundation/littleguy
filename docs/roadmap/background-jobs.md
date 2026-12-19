---
status: done
---

Background jobs: `[sandbox.limits]` for the limits of each call, and
`[jobs]` with `start_job`, `job_status`, `job_wait` and `job_cancel`. A
job runs outside the turn, holds the Sprite, and books a wake when it
ends ([ADR: Background jobs](../adr/background-jobs.md))
