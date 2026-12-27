# ADR: One tool per family

## Status

Accepted, 2026-12-10. Mark asked for it after ADR
`a-frozen-prefix-for-the-cache`. The research behind that ADR puts the tool
list of a frozen Tier 0 under 30 tools.

## Context

A request captured from `lg serve` with `lg.toml.example` carried 31
tools in about 18,000 characters of schema, about 4,500 tokens. Every one
was littleguy's own. A daemon with a search key, `run_code`, MCP servers,
Google, saved scripts or the fleet tools of zerg sends more, so 40 or
more is likely. Each tool costs room on every model call, and a model
picks worse from a long list.

Many of the tools were one family split by verb: five tools of goals and
ideas, four of notes, two of wakes, four reads of the run log. The
`memory` tool of the engine already does one family with an `action`.

Two rules of littleguy keep a merge from being free:

- **The effect of a tool is per tool.** A run that may only read keeps
  the `ReadOnly` tools: a camel reply route (ADR 0054) and a sub-run with
  `only_effects(ReadOnly)`. A tool that reads and changes is `Internal` at
  least, so such a run would lose its reads.
- **A label is per tool.** A tool with the `untrusted_input` label taints
  the run that calls it, and the Rule of Two then holds back its writes.
  A merged tool takes the labels of each part, so a trusted read that
  joins an untrusted one taints a run that it did not taint before.

## Decision

- **One tool per family, split by effect and label.** Each family has at
  most one tool that changes and one that reads. A read with no label does
  not join a read with one.

  | Tool | Effect, label | Replaces |
  |---|---|---|
  | `plan` (`action`) | Internal | `add_idea`, `research_idea`, `conclude_idea`, `propose_goal`, `goal_progress` |
  | `list_plans` (`goal`, `idea`, `draft`) | ReadOnly, untrusted | `list_plans`, `read_skill_draft` |
  | `wake` (`action`: `book`, `cancel`) | Internal | `wake_me`, `cancel_wake` |
  | `note` (`action`: `write`, `delete`) | Internal | `write_note`, `delete_note` |
  | `read_note` (no `name` lists) | ReadOnly, untrusted | `read_note`, `list_notes` |
  | `run_log` (`view`: `runs`, `failures`, `wakes`, `fetches`) | ReadOnly, untrusted | `recent_runs`, `failed_attempts`, `recent_wakes`, `web_fetch_stats` |

- **`model_usage` and `config_summary` stay apart.** Each holds no text
  from outside, so each carries no label. A look at the cost or the setup
  does not taint a run.
- **The actions of `plan` keep the old names.** The heartbeat, reflection
  and follow-up prompts name `plan action goal_progress` and so on. A
  prompt of an owner that still names an old tool reads close to the new
  call.
- **`run_log` lists only the views that this daemon has.** `wakes` needs
  the memory store, and `fetches` needs the memory store and `web_fetch`.
  `[tools] runs` now turns the tick log view on and off too. It came with
  `[tools] plans` before.
- **A test holds the budget.** The example config sends 24 tools at most.
  A new tool that does not fit joins a family, or this ADR raises the
  budget. A second test keeps each retired name out of the prompts and the
  tool descriptions.

## Consequences

- The example config sends 20 tools in place of 31. The schema text
  shrinks only from about 18,300 to 17,600 characters, because each merged
  description keeps what its parts said. The gain is the shorter list that
  the model picks from, and the room under the budget for the tools of an
  integration. Shorter descriptions, such as that of `recall`, are a
  separate change.
- The descriptions of `plan`, `wake`, `note` and `run_log` list their
  actions. Each call still names one action, so the idempotency key of a
  call does not change.
- A prompt of an owner or a skill that names a retired tool now names a
  tool that does not exist. The model sees the new tools and their
  descriptions, so it can still find the call. The table above names each
  rename for an owner who edits a prompt.
- zerg names `list_plans`, which stays. Its ADR 0003 names `wake_me` as
  history.
- The engine tools (`memory`, `load_skill`, `save_progress`) and the file
  tools stay as they are. `read_file`, `write_file`, `list_files` and
  `delete_file` differ in effect and in the workspace rule of a tick
  (ADR `a-tick-writes-its-workspace`), so they stay apart.
