# ADR: A trajectory for each op

## Status

Accepted, 2026-12-10. The owner asked for it, so that littleguy can run
on the Harness Leaderboard. It builds on ADR 0035 (one op per run) and
ADR 0026 (each capability is a feature).

## Context

The Harness Leaderboard runs an agent on Harbor tasks. It reads
`trajectory.json` from the logs directory of the agent, and scans it for
cheating. The file is an `ATIF` trajectory, version 1.8: the agent, then
one step per message and per model call, with the tool calls, their
results, and the tokens and the cost of each call. Harbor checks it
strictly:

- no unknown key in any object;
- step ids from 1, with no gap;
- `model_name`, `reasoning_effort`, `reasoning_content`, `tool_calls`
  and `metrics` only on an agent step;
- no metrics on an agent step with `llm_call_count` 0;
- each `source_call_id` names a tool call of the same step;
- tool arguments are an object;
- timestamps are ISO 8601.

littleguy keeps no such log of its own. The run log, the traces and the
History page hold names and short texts only. The engine history holds
the whole op:

- The assistant is the durable `agent` workflow, and its workflow id is
  the agent id.
- Each op is one segment, with the run id `<incarnation>:s<segment>`. It
  runs in one execution, because the engine takes a checkpoint after each
  op (ADR 0035).
- Each model turn is an `agent_model_turn` activity. Its input holds the
  run id and the window: the whole window with the system prompt first,
  or a delta on the last window. Its output holds the reply, the stop
  reason, the tokens and the cost.
- Each tool call is an `agent_tool_call` activity, with the call id in
  its input and the result in its output.
- The cost ledger has a row for each model call, with the model id and
  the latency, keyed by the completion event of the turn.
- The state snapshot after the op holds the answer and the stop.

## Decision

- **A new feature, `trajectory`**, on by default. The module
  `crates/littleguy/src/atif.rs` and its parts:
  - `model.rs`: serde types that mirror the `ATIF` v1.8 models. Each
    type denies unknown fields and skips each `None`. A message and a
    result are text only.
  - `build.rs`: a pure builder from a `RunRecord` to a `Trajectory`.
    Each rule above holds by construction.
  - `load.rs`: the reader of the history.
- **The trajectory comes from the history, after the run.** The reader
  opens the runtime database with the engine's read-only reader, so it
  takes no writer lock. It works beside a live daemon, and after the
  daemon is dropped. It adds no SQL of its own. The history is canonical:
  it holds the whole result of each call, and it holds no model call of
  a memory pass, a sweep or a tick, as a model wrapper would.
- **One op is one run id.** The reader lists the executions of the
  assistant, and keeps the turns and calls whose input names the run id,
  in history order. `Op::Last` takes the newest state of the agent: its
  last op is `<incarnation>:s<segments - 1>`. `Op::Run` names a run id.
  `Op::Message` takes the last op only when the op signal before its run
  carries the given message id, so a caller never gets the op of another
  message. `lg run` exports that.
- **The steps:**
  1. a system step with the system prompt of the first whole window of
     the op. A first window that is a delta has no system prompt, so the
     reader takes the one of the last whole window before it and marks
     the step `is_copied_context`;
  2. a user step with the message of the person, as the model read it,
     with its clock line;
  3. one agent step per completed model turn: its text, its tool calls,
     and their results in an observation of the same step. A failed turn,
     such as a delta whose prefix is gone, has no step. Its retry does.
  - Messages that the engine adds during the op get their own steps: a
    steer is a user step, the notice of a context reset is a system step,
    and a reset window is a system step with `context_management` and the
    progress notes.
- **Each result comes from the best record.** First the tool-call
  activity, with `is_error`. A call with no activity was denied, refused
  or handled by the workflow. Its result is in the window of the next
  turn, else in the transcript that the op left, else in the denial of
  its decision. The `from` key of the result's `extra` names the source.
- **Metrics per agent step.** `prompt_tokens` counts the whole prompt,
  cached tokens included. `cached_tokens`, `completion_tokens` and
  `cost_usd` follow. `extra` holds `cache_write_tokens`, `latency_ms` and
  the `stop_reason`. `llm_call_count` is the number of ledger rows of the
  turn. A cache hit has none, so its step has no metrics. With more than
  one row, the tokens and the cost are the sums of the rows.
  `final_metrics` sums the agent steps.
- **The end of the op.** The answer and the engine stop go in the `extra`
  of the trajectory and of the last agent step. A failed op has neither:
  the engine leaves the answer, the stop and the transcript of the op
  before it in the state. So when the state after the run counts more
  failures than the state before it, the reader takes nothing from it.
- **The API for `lg run`:** `atif::export(db, agent, op, info)` and
  `atif::write(path, trajectory)`. `write` makes the folder, and writes
  pretty JSON through a scratch file and a rename. `Info` carries the
  name, the version, the model name, the reasoning effort, the session id
  and extra data of the agent.

## Consequences

- One op of any database becomes a trajectory, also an op of a
  long-lived `lg serve`.
- The trajectory leaves out what the engine does not record:
  - **Reasoning.** The `OpenAI`-compatible providers drop the reasoning
    text and the reasoning tokens, so no step has `reasoning_content`
    and no metrics name reasoning tokens. Claude keeps its thinking only
    in its turn files, keyed by a hash and not by the run.
  - **Tool definitions.** No store records the tools of a request, so
    `agent.tool_definitions` stays empty. A wrapper that records the first
    request could fill it later.
  - **The owner profile.** `owner_profile::wrap` adds a system message at
    call time (ADR 0066). The history does not hold it, so the system step
    does not either. Masked results and the recap hint change only what
    the provider sees, so the trajectory shows the full results.
- A delegated child and a research sweep run in their own executions.
  Their steps are not embedded as subagent trajectories yet.
- An op that fails before it opens its segment leaves the segment count
  as it was, so `Op::Last` names the op before it. `Op::Message` refuses
  that op: its message id is not the one asked for.
