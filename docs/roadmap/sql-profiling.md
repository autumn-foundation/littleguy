---
status: done
---

SQL profiling: the time of each statement and store call of the stores,
the reads of the runtime database and the San Mateo store, slow ones
logged and kept, the plan of each new statement checked for a full scan
of a growing table (a test failure under `cargo xtask test`), fifteen
indexes and three rewrites for what it found, the `sql_profile` owner
request and the `/sql` page
([ADR: SQL profiling](../adr/sql-profiling.md))
