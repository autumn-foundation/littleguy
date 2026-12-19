# ADR: Jobs run on the host

## Status

Accepted, 2026-12-14. Mark: "they need to be able to run cargo test".

It changes [ADR: Code runs unasked on a throwaway box](code-runs-unasked-on-a-throwaway-box.md),
which refused `[jobs]` on the host backend, and the boundary row of
[ADR: One permission model](one-permission-model.md). It builds on
[ADR: Background jobs](background-jobs.md).

## Context

An agent on a Sprite codes in its checkouts. Only the host backend sees
them, so zerg tells the owner to give the agent `backend = "host"`,
`network = true`, a `work_dir` and `approve = "always"`.

On that backend, a `run_code` call ends when its clock runs out, and its
whole process group dies with it. The clock of one call is a few
minutes, and the engine cuts a tool call at nine. A `cargo test` of a
real workspace takes longer. An agent tried a double fork with its
output in a file. The group kill took the worker too, as it should.

Background jobs exist for this. The config refused them on the host
backend with one reason: "a job outlives its turn as the owner". That
reason came from the throwaway box, where `approve = "dangerous"` runs
each call unasked. It does not hold:

- `start_job` waits where `run_code` waits. Under `approve = "always"`,
  the owner approves each job. Under `approve = "dangerous"`, `run_code`
  already runs anything unasked, so a refused job protects nothing.
- A job is bounded. It has its own clock, one hour by default, and
  `job_cancel` stops it. A job that ends books a wake, so the agent
  hears of it.
- A tick may start a job only where it may call `run_code`. The
  permission model puts both tools in the `code` row.

So the refusal stopped the one path that builds a checkout, and guarded
nothing.

## Decision

1. **`[jobs]` works on the host backend.** The config check refuses only
   `[scripts]` there, because a script runs on a tick that no call
   started.
2. **A job of the host backend runs as a `run_code` call does.** It runs
   in `work_dir`, as the user of `lg`, with the environment of `lg`
   without its secrets. The files of the work folder stay, so a second
   `cargo test` reuses the `target` folder of the first. Its process
   group dies when the job ends, times out or is cancelled.
3. **A job dies with the daemon.** `lg serve` kills each process group
   of the host backend when its daemon stops, as `lg run` does when it
   cuts a task.
4. **The approval is the gate.** `start_job` keeps the approval of
   `run_code`, and a tick keeps the `code` row of the permission model.

```mermaid
sequenceDiagram
  participant M as model
  participant D as lg serve
  participant H as host process group
  M->>D: start_job (cd checkout && cargo test)
  Note over D: approve = "always": the owner approves
  D->>H: run in work_dir, job clock
  D-->>M: job id
  M->>D: job_wait
  H-->>D: exit status, output tail
  D-->>M: outcome
  Note over D,H: the daemon stops: each group dies
```

## Options

| Option | Result |
|---|---|
| Raise the `run_code` clock of the host | Rejected alone. The engine cuts a tool call at nine minutes, and the turn blocks. |
| Wait for read-write project folders in the engine (autumn-harvest #2952) | Rejected. No build runs on a Sprite until then. Engine 0.12 has them now, and `run_code` in a project runs on its project Sprite (ADR `a-project-runs-on-its-own-sprite`). |
| Jobs on the host backend, under the approval of `run_code` | Accepted. |

## Consequences

- An agent on a Sprite runs `cargo test` in a checkout as a job, and
  stays responsive while it runs.
- An owner who adds `[jobs]` next to a host `[sandbox]` approves each
  job under `approve = "always"`. zerg drops its own copy of the refusal.
- A process that calls `setsid` still leaves the group, as it does for
  `run_code`. The host backend is no boundary, so this ADR adds none.
