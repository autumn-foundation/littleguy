# ADR: A result answers a call of its round

## Status

Accepted, 2026-12-15. It closes the survey that issue #150 asks for. It
fixes issue #260 and three faults of the same kind that no issue named.

## Context

A provider can use one call id again in a later round or a later op. ADR
0008 says that the daemon must work correctly then. Issues #139 and #149
fixed two places. Issue #150 asks for a survey of each place that keys
on a bare call id. The survey found these faults:

| Place | Key | Fault |
|---|---|---|
| `masking.rs` | call id to tool name, over the window | A later call names an old result. A skill body is hidden (issue #260) |
| `recap.rs` | call id to tool name, over the op | The recap counts a failure under the wrong tool |
| `daemon/history.rs` | call id to result, over the op | The web chat shows the later result on each call |
| `task_skill.rs` | ids of `write_task_skill` calls | The result of another tool becomes a dropped task skill |
| `watched.rs`, `editor/tools.rs` | call id to editor tool call | An editor shows two calls as one |
| `guard.rs` `Preapproved` | call id, shared by all runs | A tick grant can answer the sandbox question of another run |

These places hold: the tool stores key by `call_key` (run, round and call
id). The research keys by content (ADR `the-content-keys-the-research`).
An approval claims the newest open record of its call. The trajectory
export reads the result from the window of the next turn. The steady
window cut needs only that no call is open.

## Decision

- **A result answers the first open call of its id in its round.** The
  round is the calls of the last assistant message before the result. An
  open call has no result yet. The engine answers the calls of a round in
  call order, so each call gets its own result. A result with no open call
  answers nothing.
- **One kernel picks the call.** `littleguy_core::call_answer::answered_by`
  picks it. `formal/verus/src/call_answer.rs` proves that it gives the
  first open call or none, that a result never answers two calls, and
  that a call never gets two results.
- **One module pairs a window.** `crate::tool_pairs::Pairs` gives the call
  of each result and the result of each call. Masking, the recap, the
  history, the task skill drop and the harvest use it. The pair of a
  result depends only on the messages before it, so the cache prefix
  stays.
- **An editor sees the call key.** A tool piece and an editor call name a
  call by `call_key`, which is unique in the session.
- **A grant holds the run.** `Preapproved` keys a mark by the run and the
  call id.

## Consequences

- New code that reads tool results from a window uses `Pairs`. It does
  not build a map from a call id.
- A window from before this change pairs the same way. No stored data
  changes.
- An editor gets a longer tool call id. The ACP needs only that it is
  unique in the session.
