# ADR: Background work holds the Sprite

## Status

Accepted. It extends M5.5 of ADR 0051 from jobs and ticks to all
background work of `lg serve`. It fixes issue #289.

## Context

A Sprite pauses about thirty seconds after its last inbound request.
`lg serve` held a Sprite task for jobs, ticks, reloads and the start.
Other background work held nothing: the fill of the vectors that wait,
the memory samples, the research that `harvest::keep` stores, the skill
eval trials, the replica ships and the epoch watch.

A pause froze such work in the middle. At the next wake, the AletheiaDB
call timeout counted the paused time, so the call failed with `timed
out after 120000ms: read`. The `skills` agent showed 48 failed reads of
236, with a p95 of 18 minutes on a 22 MiB store. Two
`snapshot.backup.tmp` files showed ships that a pause cut off.

A wrap at each call site fixes the known loops, but each new loop must
remember it. A loop that forgets fails hours later, with an error that
does not name the cause.

## Decision

1. **The store holds the Sprite.** `littleguy_core::sprite_hold` keeps
   one holder per process. `lg serve` installs its keeper at the start.
   `health::Db` takes `sprite_hold::busy_soon()` for each call, so every
   memory call holds the Sprite, whoever makes it. A process with no
   holder, such as `lg run` or a test, holds nothing.
2. **A guard holds only slow work.** `busy_soon` starts a timer on the
   runtime. After one second it takes a busy guard, and the drop ends
   both. A read of a few milliseconds never calls the Sprite API. The
   guard works from any thread, so a blocking ship can hold the Sprite.
3. **Each background loop holds each pass.** The fill, the samples and
   the eval passes run in `sprite_task::while_busy`. The epoch watch,
   the Slack and Discord events, the runtime ship and each call of the
   memory replica take `busy_soon`. A loop never holds across its idle
   wait, so an idle Sprite still pauses.
4. **Finite detached work starts through `sprite_task::spawn`.** It is
   `tokio::spawn` under `while_busy`.
5. **A test classifies each detached start.** The test
   `background_work_holds_the_sprite` counts each `tokio::spawn`,
   `runtime.spawn`, `runtime.spawn_blocking` and thread start in the
   production code of every crate. Each file with a start is listed with
   its count and the reason it is safe. A new start fails the test until
   someone classifies it.

## Consequences

- A long store call holds `lg-runs`, and the keeper counts it with the
  other guards. The Verus proof of `hold_step` still covers the keeper.
- The autumn-web replication loop writes its local snapshot before the
  upload. Only the upload holds. A pause in a local copy of a large
  memory can still cut it. A hook in autumn-web would close that gap.
- An embedder or model call with no store call holds only where its
  loop holds. Each loop of `lg serve` now does.
