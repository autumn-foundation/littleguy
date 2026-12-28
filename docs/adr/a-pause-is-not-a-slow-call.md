# ADR: A pause is not a slow call

## Status

Accepted, 2026-12-28. It amends ADR `background-work-holds-the-sprite`.
Mark asked why memory reads of `factory` and `harvest` timed out.

## Context

Each call to the memory store had a limit of 120 s on the clock of the
machine. That clock runs on while a Sprite is paused.

On 2026-12-28 the log of `factory` shows `a tick failed ... timed out
after 120000ms: read` at 14:23, 14:33 and 14:43 UTC. Each one came less
than three seconds after a health check of zerg woke the Sprite, and the
log holds nothing between those wakes. The failures at 13:35 UTC on
`factory` and 13:43 UTC on `harvest` follow a wake too. The store was not
slow. The loop started a read, the
Sprite paused in it, and the limit counted the ten minutes of the pause.

ADR `background-work-holds-the-sprite` holds the Sprite for a call that
runs for longer than one second. These wakes were shorter than that, so
the hold never came. A hold for each call would call the Sprite API at
each pass of the loop, once a second.

Three things followed from one frozen read:

- The pass of the loop failed. The loop ran it again at a later wake.
- The error stayed in the count of the memory health until a restart. So
  the `memory` check of zerg warned with no fault in the store.
- The latency of the call held the pause, which hid the real latency.

The scan of the vector fill has its own limit inside the engine, five
minutes on the same clock. It failed at a wake as `the query is not
valid`.

## Decision

1. **The limit counts awake time.** `health::Db` keeps the limit of 120 s
   itself. It waits in slices of one second, and a slice costs at most two
   seconds. A pause falls into one slice. At a wake the answer wins over
   the timer. The kernel is `littleguy_core::awake_limit`, and
   `formal/verus/src/awake_limit.rs` proves its bounds.
2. **The client and the scan get a limit of one day.** The client cannot
   leave pauses out, and one day is the most that it takes.
3. **The latency leaves pauses out.** It uses the pause watch of the SQL
   profile.

## Rejected

- **Hold the Sprite from the start of each call.** It costs two calls to
  the Sprite API at each pass, and a pause can still land before the hold.
- **A longer limit.** A Sprite can sleep for hours, and a call that hangs
  would then block the loop for as long.
- **Run a failed read again.** A write that timed out can still commit, so
  the same rule would not fit both.

## Consequences

- A call that hangs on an awake machine still ends after 120 s.
- A call that a pause of more than one day freezes still fails.
- An open calls the client before `health::Db` wraps it. There the limit is
  one day, and the start watch ends a stuck start (ADR
  `a-stuck-start-says-so`).
- A query of the engine with no time of its own keeps the engine default
  of 30 s, which counts a pause. The next call runs it again.
