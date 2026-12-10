# ADR: Tools behind a catalog

## Status

Accepted, 2026-12-10. Mark asked for it after ADR `one-tool-per-family`.
Research shows that a long tool list makes a harness worse. MCP servers
and integrations can still add tools with no limit.

## Context

The example config sends about 20 tools on each model call. Each MCP
server adds all of its tools. Each tool costs room on every call, and a
model picks worse from a long list. The provider caches the tools before
the system prompt, so a new MCP tool also makes Tier 0 miss the cache
(ADR `a-frozen-prefix-for-the-cache`).

A plain `execute_tool` dispatcher does not fit the engine. Engine 0.11
reads the effect and the labels of a tool from the tool, not from a call:

- The read-only rule and the effect set refuse a call by `tool.effect()`
  (`harness.rs`).
- The flow labels of a call are `tool.labels()` and its effect label
  (`flow.rs`). The Rule of Two reads them.
- The approval gate and the tick rule (`[tools.tick_calls]`) find a call
  by its tool name.

So one dispatcher must take the strictest effect and every label of the
tools behind it. A read-only run then loses each read, and each call
taints the run.

## Decision

- **A model lens.** A model wrapper, `catalog::Lens`, changes only what
  the provider sees:
  - It removes each catalog tool from the tool list of the request.
  - It writes each call of a catalog tool in the history as an
    `execute_tool` call.
  - It writes each `execute_tool` call in the answer as a call of the
    inner tool, before the engine reads the answer.

  So the engine sees the inner tool. Its effect, its labels, the approval
  gate, the tick caps, the idempotency key and the transcript stay exact.
  The engine needs no change.
- **Three meta tools.** Each is `ReadOnly` with no label:

  | Tool | Input | Output |
  |---|---|---|
  | `discover_tools` | `query`, `limit` | The name, summary and effect of each match. No query lists all. |
  | `describe_tool` | `name` | The description, the input schema, the effect and the labels. |
  | `execute_tool` | `name`, `arguments` | The result of the inner tool. |

  The `execute_tool` tool runs no tool itself. The lens unwraps each good
  call first. The engine runs `execute_tool` only for a call that the lens
  did not unwrap. It then returns the reason as an error.
- **The core stays in each call.** The catalog holds each tool of
  `crate::tools::Tools`, less the core. The core is the tools that a
  built-in prompt names (`plan`, `list_plans`, `wake`, `propose_skill`),
  the tools that most messages use (`read_file`, `write_file`,
  `web_search`, `web_fetch`), and `now`, the clock of a long run (ADR
  0065). The engine tools (`memory`, `load_skill`,
  `save_progress`) and the tools of the guard and research (`run_code`,
  `sweep`) never join the catalog.
- **The lens hides only what a run can find again.** It acts only when the
  request offers all three meta tools. A sub-run with a narrow mandate
  then sees its tools as before.
- **The lens never widens a run.** It unwraps a call only to a tool that
  the request offers. It never unwraps to a meta tool, and never a call
  whose `arguments` is not an object.
- **The rewrite is a pure function of the request.** Two requests with one
  history get one rewrite, so the provider cache holds.
- **A proof.** `littleguy-core::catalog` holds the two verdicts.
  `formal/verus/src/catalog.rs` proves that a hidden tool is always a
  catalog tool, never a core tool and never a meta tool. It also proves
  that an unwrap targets only an offered tool that is not a meta tool.
- **Config.** `[tools] catalog` turns the catalog on or off. It is on by
  default. `[tools] catalog_keep` names more tools for the core. A
  cargo feature, `catalog`, is on by default (ADR 0026). A build without
  it refuses each of the two keys.
- **`config_summary` shows the catalog**: on or off, and the kept names.

## Consequences

- The tool list stays the same when an MCP server adds tools. The tools
  block and Tier 0 stay in the cache.
- `TOOL_BUDGET` now counts the core and the meta tools only.
- The first call of a catalog tool in a message costs one or two more
  model rounds: `discover_tools`, then maybe `describe_tool`.
- A tool description is in a tool result, not in the tools block. The
  meta tools carry no label, as the tools block carried none. A server
  description is clipped at connect (`MAX_DESCRIPTION_CHARS`).
- The engine keeps the inner call in its history. The transcript, the
  history page, recall and the run log show the real tool name.
- A model can still call a catalog tool by its own name. The engine runs
  it. The lens writes that call as `execute_tool` in the next request.
- The masking wrapper and the recap wrapper sit outside the lens. They see
  the real tool names.
- A `describe_tool` result over the mask size is masked when its message
  ends. The model calls `describe_tool` again in a later message.

## Planning

### Brainstorm

1. One `execute_tool` with the strictest effect and all labels.
2. One dispatcher for each effect and label set.
3. An engine hook for an effect per call.
4. A model lens that unwraps `execute_tool` before the engine. (Chosen.)
5. Deferred tools and the tool search of the Claude API.
6. A list of catalog names in the system prompt.
7. Add a described tool to the tool list for the rest of the segment.
8. Promote the tools that the model uses most to the core.
9. Search with the embedder of ADR 0049.
10. Fold `describe_tool` into `discover_tools`.

Idea 1 loses reads in read-only runs and taints each call. Idea 2 adds up
to eight dispatchers. Idea 3 needs a new engine. Ideas 5 to 8 change the
tools block or the system prompt, so the cache misses. Idea 9 needs the
memory store. A word match needs nothing, so it comes first. Idea 10
breaks the three names that Mark asked for.

### Reverse brainstorm

How can this fail? Each risk has its counter and its test.

| Risk | Counter |
|---|---|
| `execute_tool` runs the inner tool and skips the policy. | It runs no tool. The lens unwraps before the engine. |
| An unwrap reaches a tool that the mandate does not give. | Unwrap only to a tool that the request offers. |
| A run with no `discover_tools` loses its hidden tools. | The lens acts only when all three meta tools are offered. |
| A hidden tool is not in the catalog. | Hide only catalog names. |
| The history rewrite changes between requests. | A pure function. A test rewrites twice. |
| Catalog text taints the run. | The meta tools carry no label. |
| `execute_tool` names `execute_tool`. | Never unwrap to a meta tool. |
| `arguments` is not an object. | No unwrap. The tool returns the reason. |
| Masking sees `execute_tool` and not the real name. | The lens sits inside masking. |
| A built-in prompt names a hidden tool. | The core holds each such tool. A test checks it. |
| A typo in `catalog_keep`. | The config checks each name. |
| The batch model sees all tools. | The lens wraps the batch model too. |
| A stream answer skips the unwrap. | `chat_stream` unwraps too. |

### Six hats

- **White (facts).** About 20 tools and 17,600 characters of schema go on
  each call. Engine 0.11 reads the effect and the labels from the tool.
  A `ChatRequest` carries the tools and the history. littleguy already
  wraps the model for masking, the recap and the owner profile.
- **Red (feelings).** A rewrite of the history feels like magic. The
  owner wants to see real tool names. The lens keeps them.
- **Black (risks).** A bypass of the policy. A miss of the cache. A model
  that does not find a tool. More rounds and more latency. Tests that
  count the tools change.
- **Yellow (benefits).** A frozen tools block. A budget for the core only.
  Integrations scale. No engine change. Exact policy checks.
- **Green (new ideas).** The lens in place of a dispatcher. An empty query
  lists all. `describe_tool` shows the effect and the labels. A later
  promotion of busy tools at a reload.
- **Blue (process).** This ADR first. Then the kernel and its proof. Then
  failing tests: the kernel, the lens, the meta tools and a daemon run.
  Then the code. Then a review from many angles.
