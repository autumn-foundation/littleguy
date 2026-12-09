# ADR: A broken call sends again

## Status

Accepted. It carries out "a wake re-opens each connection" of ADR 0051
for the clients of littleguy. It is part 3 of issue #243.

## Context

A Sprite pause drops each open TCP connection (ADR 0051). The process
freezes, and it runs on at the wake. A call that was in flight at the
pause, or that takes a pooled connection after the wake, then fails
before any answer comes. reqwest calls this `error sending request`.

The logs of 2026-12-09 show it at each wake, ten minutes apart:

- The zerg ownership call failed with `outbound HTTP request failed:
  error sending request`. Its next call, a few seconds later, got 200
  on a new connection.
- The embeddings failed in the same way, and the memory fill backed off
  for up to a minute each time.
- The Tigris replica list of the engine failed too.

The autumn-web client retries a connect error and a timeout, but not a
connection that broke under the request. It never retries a `POST`
unless the caller asks. The engine retries a failed model call, but only
after its own backoff. The Sprite can pause again before that backoff
ends.

## Decision

A call of littleguy that breaks before any answer goes once more, at
once, on a fresh connection. The kernel `resend` in `littleguy-core`
decides. It resends when the send broke, did not time out, and the call
is repeatable, and only after the first send.

- **The models.** `littleguy_models::http::Http` holds two clients. The
  pooled one sends first. The fresh one keeps no idle connection, so its
  request opens a new one. Chat calls (Claude and every
  OpenAI-compatible server), the embeddings and the batch polls are
  repeatable. A batch submit is not. A lost answer can hide a batch that
  OpenRouter made, and a second send would pay for it twice. A failed
  submit stays with the engine, as before.
- **The zerg ownership store.** The resend goes on a new autumn-web
  client, so it has no pool. Each ownership call is keyed by the owner,
  so it is repeatable. A renewal or a release of one epoch decides the
  same. A second claim takes the grant that zerg gives it, and nothing
  used the first.
- **A timeout does not resend.** A slow host is not a broken connection,
  and a second wait would double the delay.

`formal/verus/src/resend.rs` proves that a call goes twice at most, and
that a call that is not repeatable, that timed out, or that got an
answer goes once.

## Options

- **A short idle timeout on the pool.** A pooled connection older than
  the idle window would close before a reuse. But it does not help a call
  that was in flight at the pause. It also depends on a clock that runs
  through the pause.
- **A retry with backoff in each client.** The engine already retries
  model calls, and the fence watch renews each five seconds. A backoff in
  the client only adds delay.
- **One resend, at once, on a fresh connection (chosen).** It recovers
  the call that the pause broke, while the Sprite is awake. It never
  sends a call more than twice.

## Consequences

- The first call after a wake lands on its second send, a moment later.
  The fence watch renews on the wake, and the memory fill does not back
  off.
- A model call that broke may run twice on the provider, if its first
  send reached it. The engine retry already allowed that. A batch submit
  never runs twice.
- The replication clients of the engine live in autumn-web, and they do
  not resend. They retry at their next interval. A fix there waits for an
  autumn-web upgrade.
- Each resend logs one line at `info`, so a wake shows in the logs.
