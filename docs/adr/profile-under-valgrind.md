# ADR: Profile under valgrind

## Status

Accepted, 2026-12-06. Mark asked for a valgrind, callgrind and DHAT
profiling harness to drive performance work in littleguy, zerg and the
engine. zerg takes the same harness in its ADR `profile-under-valgrind`.

## Context

littleguy had no benchmark and no profiler run. A slow path showed up
only when a person noticed it. Wall-clock benches are noisy in the cloud
and in CI, where most work here runs, so a two percent change hides in
the noise.

Valgrind runs the program on a virtual CPU and counts each instruction.
The count of one run is the same on each machine with the same build, so
a small change shows. Its tools cover the three questions that matter
here:

- **Callgrind**: where the instructions go, with the call graph.
- **DHAT**: how many heap blocks a path allocates, and how long they live.
- **Memcheck**: invalid reads and leaks in the C code under the
  workspace: SQLite and the TLS provider.

## Decision

`cargo xtask profile` is the one entry point. It has two runs.

- **`profile bench`** runs the benches of the workspace with
  [gungraun](https://crates.io/crates/gungraun), the successor of
  iai-callgrind. Each bench runs once under callgrind, with its setup
  outside the count. `--tool dhat` and `--tool memcheck` add those tools.
  `--save-baseline` and `--baseline` compare two runs, and `--fail-over`
  fails on growth above a percentage. The benches sit beside their crate
  in `benches/` and cover the kernels: the HTML pass of `web_fetch`, the
  thin page check, the hashing embedder and the config parse.
- **`profile daemon`** builds `lg` in the `profiling` profile (release
  with line tables), runs `lg serve` under one valgrind tool with an
  offline model and a fixed config, sends messages through `lg chat`, and
  stops it. The profile and a summary land in `target/profile/`.

The gungraun runner must match the library version, so the command
checks `gungraun-runner --version` against `Cargo.lock` and prints the
install line when they differ.

A change that claims a speed-up keeps the old code as a test reference
where it can: a property test holds the new path to the old output.

## Consequences

- CI does not run the harness yet. It needs valgrind and the runner on
  the runner image, and the counts move with each toolchain. A later
  entry can add a job that compares a PR with `main`.
- Valgrind hides CPU extensions such as SHA-NI. A hash shows far more
  instructions than it costs on real hardware, so a hash at the top of a
  profile needs a check outside valgrind before it gets a fix.
- Callgrind counts instructions, not waits. A path that waits on disk or
  on a lock looks cheap. The SQL timing of the thread "Profile SQL across
  zerg and littleguy" covers that side.
- [`docs/profiling.md`](../profiling.md) lists each finding and its fix.
