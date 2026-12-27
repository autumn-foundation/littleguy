# ADR: The four golden signals

## Status

Accepted, 2026-12-27. Mark asked for skill telemetry and for "all the 4
golden signals". It extends ADR `opentelemetry`. The zerg side is zerg ADR
`the-four-golden-signals`.

## Context

ADR `opentelemetry` sends the time of each model call, tool call and job.
That covers latency and a part of traffic and errors. A look at the
backend on 2026-12-27 showed what it does not cover:

- **Skills.** The engine runs `load_skill` itself, so no tool span shows a
  load. The gate log and the evals of a skill stay on the Sprite.
- **Prices.** The backend guesses the price of each call from the model
  name. A call on a subscription and a call of an unknown model both show
  as zero dollars.
- **Pauses.** A Sprite stands still when nothing calls it. The clock runs
  on, so a job that slept for ten minutes looks like a slow one. The SQL
  profile knows the pauses. The spans did not.
- **Replicas.** The health page says that a replica lags. No metric tells
  an idle replica from a writer that is stuck.
- **Saturation.** Nothing said how full the machine is: memory, cores,
  the wait for a database, the wait for the loop, the disk.

## Decision

| signal | metrics |
|---|---|
| Latency | `gen_ai.client.operation.duration`, `lg.tool.duration`, `lg.job.duration`, `lg.job.active` |
| Traffic | the counts of those, `lg.model.calls`, `lg.model.tokens`, `lg.skill.loads`, `lg.db.calls` |
| Errors | `error.type` on the calls, `lg.tool.errors`, `lg.loop.errors`, `lg.replica.events` |
| Saturation | `lg.job.queued`, `lg.db.wait.time`, `lg.db.held.time`, `process.memory.usage`, `process.cpu.time`, `lg.stall.time`, `lg.disk.free`, `lg.disk.size` |

1. **Skill use comes from the answers of the model.** `SpannedModel` reads
   each `load_skill` call of an answer. `lg.skill.loads` counts it, and
   the span carries `lg.skills.asked`. So chats, heartbeats and side
   threads all count. `lg.skill.ops` counts each message op that the gate
   named a skill to, or that loaded one. The two labels `lg.skill.routed`
   and `lg.skill.loaded` show a skill that is named and never read.
   `lg.skill.kept` is 1 for each skill of the folder, so an idle skill
   shows too.
2. **Skill quality comes from the evals.** `lg.skill.trials`,
   `lg.skill.trial.score` and `lg.skill.trial.duration` carry the arm,
   `with` or `without` the skill. `lg.skill.verdicts` counts how each eval
   run and improve run ended.
3. **A skill name is a label, when the folder holds it.** ADR
   `opentelemetry` lets a label be a provider, a model, a tool name or a
   job kind. A skill name joins that list. A model can ask for any name,
   so a name that the folder does not hold counts as `unknown`. A message,
   an argument and an id stay out.
4. **Each call says what is known of its price.** `lg.usage.price` is
   `plan`, `known`, `zero` or `missing`. `lg.usage.cost_usd` and
   `lg.model.cost` hold known dollars only. A missing price is never a
   zero, so a page can show which part of the calls a total covers.
5. **A job shows three times.** `lg.elapsed_ms`, `lg.paused_ms` and
   `lg.active_ms` stand side by side on its span. The active time is the
   elapsed time without the pauses, and never below zero. The slow log of
   the SQL profile gets `elapsed_ms` beside `ms`, the active time, and
   `paused_ms`. Deadlines still use the clock of the wall.
6. **Replica freshness has an age.** `lg.replica.unsent.age` counts from
   the last ship that worked, while bytes wait or a ship fails. It is an
   upper bound: lg cannot see when a write came. It is zero for an idle
   replica. Only a ship that leaves nothing ends it, so a renewed lease
   never clears a failure. `lg.replica.pending`, `lg.replica.failing` and
   `lg.replica.last_ship.age` stand beside it, for `runtime`, `tenant` and
   `memory`. The memory ships whole generations and counts no bytes, so it
   sends no `lg.replica.pending`. `lg.replica.events` counts ships,
   failures, lapses, reopens and pruned generations. Side threads count
   there under one name, `thread`.
7. **A gauge reads at the export.** So no value goes out older than it is.
   A system with no `/proc` sends no memory, core or stall metric.
8. **The bounds of a histogram fit its unit.** The default bounds of
   OpenTelemetry count milliseconds, so each call under 5 s landed in one
   bucket, and each percentile read 4.75 s. Times now have bounds from
   10 ms to an hour, and tokens up to a million. This also changes
   `lg.job.duration`, `lg.tool.duration` and the `gen_ai.client` metrics.

## Consequences

- A paused Sprite sends nothing. Its gauges stop, and zerg tells a
  sleeping agent from a dead one.
- autumn-web counts no failed ship of the tenant and the memory for a
  caller, so `lg.replica.events` covers the runtime and the side threads
  only for ships. The gauges cover all three.
- The outcome of an op that loaded a skill needs a join in the backend:
  the span with `lg.skills.asked` and a failed span share a trace.
