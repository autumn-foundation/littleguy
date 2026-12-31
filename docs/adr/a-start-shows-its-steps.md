# ADR: A start shows its steps

## Status

Accepted, 2026-12-31. Mark asked on 2026-12-31 for "some indicator of what
exactly is happening" after a start of 3 min 34 s. It adds to ADR
[a stuck start says so](a-stuck-start-says-so.md). The chat page of zerg is
the other half (zerg ADR `a-chat-waits-for-its-agent`). Its roadmap entry is
[a-start-shows-its-steps](../roadmap/a-start-shows-its-steps.md).

## Context

The 503 of a hook named the step that ran, and forgot each step before it.
So a page could not say how far a start was.

`lg serve` also opened the tenant database before it bound its port. That
took about 65 s of that start. Nothing listened in that time, so a page saw
the 502 of the Sprite proxy, as for a Sprite that is down.

## Decision

- **The answer lists the steps that ended.** After the line of the step
  that runs, there is a line `done: <step> in <time>` for each one, the
  first one first. zerg reads these lines, so a change of their form needs
  a change there.
- **The open of the tenant database is a step.** The app binds its port
  first, and the start opens the durable files then. The checks for a
  second daemon, a used port and a handed-off home still run before the
  bind. A failed open answers with its reason and stops lg, as each other
  failed step does.

The open of the tenant database is under the watch of the start now. It
ends after 40 minutes, and it holds the Sprite awake while it runs.

## Consequences

- A stop during the open of the tenant database waits for its end, as in
  each other step.
- A zerg from before its half shows the new lines as plain text in the
  status line.
