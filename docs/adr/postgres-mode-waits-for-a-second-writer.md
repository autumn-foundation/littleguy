# ADR: Postgres mode waits for a second writer

## Status

Deferred, 2026-12-14. A Keystone run wrote it. Review by 2027-06-14.

## Context

ADR 0001 put the daemon on one SQLite file and said: "A second machine
needs Postgres mode, planned for a later milestone behind a feature."
The roadmap still lists M5, Postgres mode, as planned. Issue #31 says
that Mark deferred it. Nothing records why, or when to look again.

The second machine came another way. ADR `durability` keeps one owner
per `lg serve`. The tenant database and the runtime ship to a replica,
and zerg moves an owner to a new Sprite under the epoch fence. So no
owner needs two writers on one database, and the fence forbids it.

Evidence, from the record of `main` on 2026-12-14:

- No dated fact forces the mode. No roadmap entry, issue or zerg ask
  names an owner who runs Postgres. `autumn-harvest-sqlite` 0.11.0 is
  current on crates.io (2026-11-21), with no end of life.
- No commit of the 353 on `main` since 2026-12-06 added a Postgres path
  to `crates/`. The word is only in two doc comments on the San Mateo
  store.
- The cost of the mode grows. `littleguy-stores` held 35 tables and
  16.4k lines on 2026-12-06, and 55 tables and 26.7k lines on 2026-12-14
  (`git grep -c 'CREATE TABLE'` at each date).
- The SQL is in one place. Of the 8 workspace crates, only
  `littleguy-stores` builds `rusqlite`. `crates/littleguy` has it as a dev
  dependency, for tests that read what the daemon wrote. The engine
  backend type `autumn_harvest_sqlite` appears in 15 files.

## Decision

- Postgres mode is a two-way door, and nothing forces it. It waits. The
  roadmap entry moves from planned to idea.
- The default stays ADR 0001: one daemon, one SQLite file.
- Two seams stay open. Only `littleguy-stores` ships a SQL driver, and
  the engine runtime is built in `crates/littleguy`. A port touches those
  two places. `cargo xtask ci` runs the store seam check
  (`xtask/src/store_seam.rs`), which fails when another crate ships a
  SQL driver. No layer over the database comes with it.

Revisit at the first of these:

- An owner, with a date, needs `lg serve` on a Postgres that they run.
- One owner needs two live writers, which ADR `durability` forbids today.
- autumn-harvest dates an end for its SQLite backend.
- 2027-06-14.

## Consequences

- To undo the deferral is to start the work. Its size is an estimate,
  not a measure: a port of 55 tables plus the runtime swap, about 6 to
  10 engineer-weeks today, and more with each new table.
- A PR that runs SQL outside the stores crate fails CI, and names this
  ADR.
