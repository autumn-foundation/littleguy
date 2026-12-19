# ADR: SQLite keeps its plans

## Status

Accepted, 2026-12-14. A Bolt run measured it.

## Context

A daemon run of 45 offline messages spends 20.6% of its instructions in
the SQLite compiler (`sqlite3LockAndPrepare`, callgrind,
`cargo xtask profile daemon --messages 45`). One third of that work,
7.0% of the run, is 2,048 calls of `sqlite3Reprepare`: a statement that
the cache already holds compiles again.

SQLite 3.54 lets a bound value change a plan. When the compiler sees a
`col = ?` term that no index serves, a `LIMIT ?` or a `LIKE ?`, it marks
the parameter (`sqlite3VdbeReprepareOnBind`). A later change of that
value expires the statement, and its next step compiles it again.

The statement cache of rusqlite clears the bindings of each statement
that it takes back (`sqlite3_clear_bindings`). SQLite expires a marked
statement on that clear, whatever value comes next. So each reuse of a
marked statement compiles it again, and the cache saves nothing for it.
A gdb trace of a native run found the marks in `whereLoopOutputAdjust`
(571 of 656) and `computeLimitRegisters` (64). The statements are the
engine's: `due_timers`, the pending signals, the history load, the run
listing, the LLM ledger.

The engine owns those statements, and littleguy cannot reach the
connections of the engine. But littleguy builds the one copy of SQLite
in the binary: `libsqlite3-sys` compiles it with the `bundled` feature,
and it reads extra flags from `LIBSQLITE3_FLAGS`.

## Decision

`.cargo/config.toml` sets `LIBSQLITE3_FLAGS = "SQLITE_ENABLE_QPSG"`.
Each connection of the binary starts with the query planner stability
guarantee on. The plan of a statement no longer depends on a bound
value, so SQLite marks no parameter and never expires a statement for a
new value.

| Run (callgrind, 45 messages) | Before | After | Change |
|---|---:|---:|---:|
| Instructions, whole run | 2,019,577,181 | 1,868,726,334 | -7.5% |
| `handle_op`, all messages | 1,727,115,347 | 1,584,930,865 | -8.2% |
| One tick | 2,512,399 | 2,110,047 | -16.0% |
| `sqlite3Reprepare` | 141,254,996 | 0 | -100% |

The test `crates/littleguy-stores/tests/statements_compile_once.rs`
fails when the flag is gone.

## Consequences

- A plan is the plan of an unknown value. SQLite no longer picks a
  partial index from a bound value, nor runs the `LIKE` prefix
  optimization on a bound pattern. No index of the runtime or the
  stores needs either: the partial indexes of the engine test only
  `IS NOT NULL`, and the `LIKE` columns use the `BINARY` collation,
  where a case-blind `LIKE` gets no prefix optimization anyway.
  `cargo xtask profile sql --turns 800` reads the same VM steps and the
  same plans with the flag as without it.
- No `sqlite_stat4` table exists, so the guarantee drops no statistic.
- The flag reaches each build that runs cargo in this checkout: CI,
  `cargo xtask dist` and the container (the `Dockerfile` copies
  `.cargo`). A build outside the checkout, such as `cargo install` of a
  published crate, does not read it and keeps the old cost.
- A `LIBSQLITE3_FLAGS` of the shell wins over the file. It replaces the
  flag, so add `SQLITE_ENABLE_QPSG` to it.
- The engine can drop the cost for every user of it: no `col = ?` mark on
  a cached statement, or a cache that does not clear bindings. That is a
  matter for autumn-harvest.
