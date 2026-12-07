# ADR: The spend of an agent

## Status

Accepted, 2026-12-06. zerg reads it for its Spend page (zerg ADR
`spend-on-the-fleet`).

## Context

Each model call writes a row in the cost ledger of the runtime: model,
tokens, cost in micro dollars and latency. A reply carries the usage of
its own op (issue #61). The `run_usage` tool of the assistant sums the
ledger by model. No owner request reads it. So zerg cannot say what an
agent spent, and the ticks and heartbeats never reach zerg as replies.

## Decision

- A new owner request `spend { since_ms }` answers
  `spend { since_ms, models }`: one row for each model since `since_ms`,
  the most expensive first. Each row holds the calls, the input and
  output tokens, the cost of the priced calls in micro dollars and the
  count of calls with no price.
- It is a read beside the loop (ADR 0038). It opens the runtime database
  read only through the run log, with one fixed query, so it never waits
  for a run and never writes.
- Only the owner may. A request from anyone else gets the owner error.
- `lg spend [--days N]` (one day by default) prints one line for each
  model and a total. A cost with unpriced
  calls is a floor and carries a `+`.

## Consequences

- The ledger keeps the rows of the runs that `[runs] keep_days` keeps
  (30 days by default). A window that starts earlier comes back short.
  zerg keeps its own history if it needs a longer one.
- A request to a paused Sprite wakes it. zerg asks only when the owner
  asks.
