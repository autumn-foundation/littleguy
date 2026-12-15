# ADR: A result answers a call of its round

## Status

Accepted, 2026-12-15. It closes the survey that issue #150 asks for. It
fixes issue #260 and six faults of the same kind that no issue named.

## Context

A provider can use one call id again in a later round, a later op or a
run at the same time. ADR 0008 requires the daemon to work when a model
uses a call id again. Issues #139 and #149 fixed two places. Issue #150
asks for a survey of each place that uses a bare call id as a key. The
survey found these faults:

| Place | Key | Fault |
|---|---|---|
| `masking.rs` | call id to tool name, over the window | A later call names an old result. Masking hides a skill body (issue #260) |
| `recap.rs` | call id to tool name, over the op | The recap counts a failure under the wrong tool |
| `daemon/history.rs` | call id to result, over the op | The web chat shows the later result on each call |
| `task_skill.rs` | ids of `write_task_skill` calls | The drop replaces the result of another tool |
| `watched.rs`, `editor/tools.rs` | call id as the editor tool call id | An editor shows two calls as one |
| `guard.rs` `Preapproved` | call id, for all runs | A tick grant can answer the sandbox question of another run |
| `approvals.rs` `claim_approval` | wait signal `tool_approval:<round>:<place>:<call id>` | Each op starts its rounds at 0. A later op finds the closed record of an earlier op, and its own wait gets no record |
| `atif/load.rs` `result_in` | last result of the call id | The export can show the result of an earlier round |

These places are already correct. The tool stores use `call_key` as the
key. The research uses its content as the key (ADR
`the-content-keys-the-research`). The telemetry only shows the id.

## Decision

- **A result answers the first open call of its id in its round.** The
  round is the calls of the last assistant message before the result. An
  open call has no result yet. The engine answers the calls of a round in
  call order, so each call gets its own result. A result with no open
  call answers nothing.
- **One kernel picks the call.** `littleguy_core::call_answer::answered_by`
  picks it. `formal/verus/src/call_answer.rs` proves that it gives the
  first open call or none. A result never answers two calls, and a call
  never gets two results.
- **One module pairs a window.** `crate::tool_pairs::Pairs` gives the call
  of each result and the result of each call. Masking, the recap, the
  history, the task skill drop, the harvest and the export use it. The
  pair of a result depends only on the messages before it, so the cache
  prefix stays the same.
- **An editor sees the call key.** A tool piece and an editor call name a
  call by `call_key`: the run, the round and the call id.
- **A grant holds the run.** `Preapproved` keys a mark by the run and the
  call id.
- **A closed approval lets go of its signal.** The wait of a later op then
  claims its own record.

## Limits

- **One id twice in one round.** `call_key` gives the two calls one key.
  The tool stores then see a retry, and an editor shows one call. The
  steady window cut and `atif/build.rs` also use the bare id inside one
  round. The engine runs the calls of a round one at a time, so no two
  editor writes overlap. `Pairs` keeps the two calls apart.
- **A result with no call.** A result after a text answer, or before any
  call, answers nothing. The engine does not make such a window. The old
  map paired it by id.
- **A call id with a `:`.** `call_key` then reads two ways. The engine
  makes no such id (`littleguy_core::run_key`).

## Consequences

- New code that reads tool results from a window uses `Pairs`. It does
  not make a map from a call id.
- A window from before this change pairs the same way. No stored data
  changes.
- An editor gets a longer tool call id. The ACP asks for an id that is
  unique in the session. The call key gives that, except in the first
  limit above.
