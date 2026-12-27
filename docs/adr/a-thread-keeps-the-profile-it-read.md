# ADR: A thread keeps the profile it read

## Status

Accepted, 2026-12-27. A Bolt performance run measured the side threads.

## Context

The engine reads the profile of an agent once, at the start of a run, and
keeps it over a restart. So a daemon sends `Control::ReloadProfile` before
its first op (ADR 0035). `lg serve` does that once in its life.

The daemon of a side thread opens for a message and closes after it (ADR
`a-littleguy-has-side-threads`). So each message to a thread sent a
reload. That is one more op of the engine: a signal, a drive, and one more
run in the file of the thread. Callgrind counted it as 13% of a message
after 10 messages and as 16% after 40. The profile was the same each time.

## Decision

- **The host keeps the profile that the run of a thread read last.** The
  daemon of the thread gives it at its close, in memory.
- **The next daemon compares.** An equal profile needs no reload. Another
  one, or none, sends the reload as before.
- **The compared value is the whole read.** It is the `ProfileRead` that
  the harness gives the engine: the system prompt, the model, the window,
  the limits, the guidance of the tools and whether an overlay store
  exists. So a reload of the config, a new line in the profile of the owner
  or a new tool still reaches the next message. The engine reads the
  overlay itself at each op.
- **Doubt sends the reload.** A daemon takes the kept profile at its open,
  and gives it back only when it closes with no reload due. After a
  restart, a failed open or a close before the reload, the host has none.
- **A kernel decides.** `littleguy-core::subthread` holds `keeps_profile`
  and `reads_again`. `formal/verus/src/subthread.rs` proves that an op of a
  thread always runs on the profile of the daemon that runs it.

The main chat does not change. Its daemon opens once.

## Consequences

- The measurements are in [`docs/profiling.md`](../profiling.md).
- The file of a thread gets one run for a message, not two.
- `lg serve` holds one profile for each thread that it ran since its start,
  about the size of the system prompt.
