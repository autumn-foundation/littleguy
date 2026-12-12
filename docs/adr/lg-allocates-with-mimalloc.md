# ADR: lg allocates with mimalloc

## Status

Accepted, 2026-12-12. Mark chose mimalloc after the Bolt findings of
issue #314.

## Context

A daemon run of 200 offline messages spends 36% of its instructions in
the glibc allocator (callgrind, `cargo xtask profile daemon --messages
200`). DHAT counts about 85,000 heap blocks for each message. Most of
them are the `serde_json` maps of the engine's replay and state decode.
The engine owns that work, so littleguy cannot make it allocate less.

glibc keeps 7 chunks of each size in the cache of a thread. Past that, a
call goes to the bins of an arena, and a free of a large block runs
`malloc_consolidate`. The daemon makes and drops many small values on
several tokio threads, which is the case that hurts that design.

Three choices were measured on one machine in one session:

| Build | Instructions | Peak RSS |
|---|---|---|
| glibc, defaults | 17.55G | 72.7 MB |
| glibc, `GLIBC_TUNABLES=glibc.malloc.tcache_count=128` | -8.2% | 75.9 MB |
| glibc, `tcache_count=4096` | -24.9% | 99.9 MB |
| mimalloc | -31.0% | 108.9 MB |

## Decision

`lg` allocates with [mimalloc](https://crates.io/crates/mimalloc), the
`#[global_allocator]` of `crates/littleguy/src/main.rs`. The cargo
feature `mimalloc` turns it on, on by default (ADR 0026). A build without
the feature uses the allocator of the C library.

A glibc tunable was not chosen. It is an environment variable that the
C library reads at start, so it reaches only the processes whose launcher
sets it. The allocator in the binary reaches each `lg` process.

## Consequences

- A message and an idle tick cost about a third fewer instructions.
- Peak memory after 200 messages grows by about 36 MB. mimalloc keeps
  freed pages of each thread for reuse.
- The build compiles the C source of mimalloc. The toolchain already
  compiles SQLite, so it needs no new tool.
- DHAT and memcheck replace the allocator of the C library, so they see
  no call of mimalloc. `cargo xtask profile daemon --tool dhat` and
  `--tool memcheck` build `lg` with each default feature but `mimalloc`.
  Callgrind counts any allocator, so its build is the build that an owner
  runs.
