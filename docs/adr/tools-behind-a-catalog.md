# ADR: Tools behind a catalog

## Status

Accepted, 2026-12-10. Mark asked for it after ADR `one-tool-per-family`.
Amended by ADR `catalogs-search-by-meaning`: `discover_tools` also ranks
by meaning (idea 9).
Research shows that a long tool list makes a harness worse. MCP servers
and integrations can still add tools with no limit.

## Context

The example config sends about 20 tools on each model call. Each MCP
server adds all of its tools. Each tool costs room on every call, and a
model selects a tool less accurately from a long list. The provider caches the tools before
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
  - It writes each valid `execute_tool` call in the answer as a call of
    the inner tool, before the engine reads the answer. It adds a mark to
    the call id (`Wrapping::mark`).
  - It writes each call with the mark in the history as the
    `execute_tool` call that the model sent, and it removes the mark. The
    provider never sees a mark.

  So the engine sees the inner tool. Its effect, its labels, the approval
  gate, the tick caps, the idempotency key and the transcript stay exact.
  The engine needs no change.
- **Three meta tools.** Each is `ReadOnly` with no label:

  | Tool | Input | Output |
  |---|---|---|
  | `discover_tools` | `query`, `limit`, `offset` | The name, summary and effect of each match, a page at a time. |
  | `describe_tool` | `name` | The description, the input schema, the effect and the labels. |
  | `execute_tool` | `name`, `arguments` | The result of the inner tool. |

  A call with no query lists the whole catalog, up to 100 tools. A call
  with a query lists 20 matches by default. Each result gives `offset`
  and `more`. When `more` is above 0, `next` names the offset of the next
  page. The kernel `catalog::page` proves that the pages list each match
  once, in order. `discover_skills` pages the same way.

  The `execute_tool` tool runs no tool itself. The lens unwraps each
  valid call first. The engine runs `execute_tool` only for a call that the lens
  did not unwrap. It then returns the reason as an error.
- **The core stays in each call.** The catalog holds each tool of
  `crate::tools::Tools`, without the core tools, the `catalog_keep`
  tools and the meta tools.
  - Built-in prompts name `plan`, `list_plans`, `wake` and
    `propose_skill`.
  - Most messages use `read_file`, `write_file`, `web_search` and
    `web_fetch`.
  - `now` gives the current time during a long run (ADR 0065).

  The engine tools (`memory`, `load_skill`,
  `save_progress`) and the tools of the guard and research (`run_code`,
  `sweep`) never join the catalog.
- **The lens hides only what a run can find again.** It acts only when the
  request offers all three meta tools. A sub-run with a narrow mandate
  then sees its tools as before.
- **The lens never widens a run.** It unwraps a call only to a tool that
  the request offers and that the lens hides. So it never unwraps to a
  core tool or a meta tool.
- **The history shows each call as the model sent it.** The Claude adapter
  replays a thinking block only when the next request shows the turn
  exactly (`claude::turn_context`). So the lens unwraps only the exact
  form `{"name": .., "arguments": {..}}`. It leaves each other call as it
  is, and `execute_tool` returns the reason. A direct call of a hidden
  tool has no mark, so the history shows it as it is.
  The lens wraps the model even with the catalog off. A reload can turn
  the catalog off after a run used it, and the lens still restores each
  marked call. A build without the feature has no lens.
- **One extra wrapper comes off.** A model can wrap a call twice. The
  fleet sent `{name: execute_tool, arguments: {name: X, arguments}}`. It
  also sent a call of `X` with an input of the keys `name` and `arguments`,
  which is `{name: X, arguments: {name: X, arguments}}`. The lens takes off
  one extra wrapper when the call can mean one thing only (`peels`):
  - Both layers have the exact form.
  - The outer name is `execute_tool`, which is not a catalog tool. Or the
    two names are the same, and the schema of `X` takes no `arguments`. A
    schema that can take one more property keeps its input. Few MCP
    servers set `additionalProperties: false`. Without it, the schema must
    not list `name` either, because an input with a known `name` can be
    real.

  The rule of the inner tool stays: the run offers it and the lens hides
  it. The engine then checks its effect, its approval and its caps. Each
  shape has its own mark on the call id, so the history still shows the
  call as the model sent it. Every other form gets a refusal, as before.
- **Guidance stays visible.** A refine overlay can change the description
  of a tool. The lens hides a tool only when the request shows the same
  definition as the catalog. So the model reads the guidance.
- **The meta tools know the guided tools (issue #273).** The meta tools
  read the catalog of the start, not the request. So the lens adds the
  names of the guided tools to each `discover_tools` call, and to a
  `describe_tool` call of such a tool. It adds them as the input key
  `in_tool_list`, and it adds a second mark to the call id (`NOTED_MARK`).
  `describe_tool` then tells the model to call the tool by its own name,
  as for a kept tool. `discover_tools` says the same in place of the old
  summary. The lens removes the key and the mark from the history, so the
  provider sees the call as the model sent it. The transcript of the
  engine keeps the key. With no guided tool, no call changes.
- **The rewrite is a pure function of the request.** Two requests with one
  history get one rewrite, so the provider cache stays valid.
- **A proof.** `littleguy-core::catalog` holds the verdicts.
  `formal/verus/src/catalog.rs` proves that a hidden tool is always a
  catalog tool, never a core tool and never a meta tool. It also proves
  that an unwrap targets only an offered tool that the lens hides, in the
  exact form. It proves that a peel of an extra wrapper never changes the
  tool that the call names.
- **Config.** `[tools] catalog` turns the catalog on or off. It is on by
  default. `[tools] catalog_keep` names more tools for the core. A
  cargo feature, `catalog`, is on by default (ADR 0026). A build without
  it refuses each of the two keys, at start and at a reload. A kept name
  that matches no tool gives a warning at start.
- **`config_summary` shows the catalog**: on or off, and the kept names.

## Consequences

- The tool list stays the same when an MCP server adds tools. The tools
  block and Tier 0 stay in the cache. ADR `skills-behind-a-catalog` adds
  the meta tools even when the catalog holds no tool, so the first MCP
  server keeps the cache too. It also puts `discover_skills` in the
  core.
- A new budget, `CORE_BUDGET` (16), counts the core, the meta tools and
  the engine tools. `TOOL_BUDGET` (24) still counts each tool of the
  daemon.
- The first call of a catalog tool in a message costs one or two more
  model rounds: `discover_tools`, then maybe `describe_tool`.
- A tool description is in a tool result, not in the tools block. The
  meta tools carry no label. The tools block also has no label. A server
  description is clipped at connect (`MAX_DESCRIPTION_CHARS`).
- The engine keeps the inner call in its history. The transcript, the
  history page, recall and the run log show the real tool name.
- A model can still call a catalog tool by its own name, for example when
  a tool result names it. The engine runs it. The history shows the call
  as it is.
- The masking wrapper and the recap wrapper sit outside the lens. They see
  the real tool names. A mask placeholder names the real tool. The model
  can call it by that name, and the engine runs it.
- Masking hides a `describe_tool` result over the mask size when its
  message ends. The model calls `describe_tool` again in a later message.
- `discover_tools` scores each query word once for each tool, and a word
  of one or two letters matches only a name. An MCP server can still fill
  its descriptions with many words. The `[id]` prefix, the effect and the
  approvals still apply, as in a full tool list.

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

How can this fail? Each risk has its counter. The tests cover each
counter.

| Risk | Counter |
|---|---|
| `execute_tool` runs the inner tool and skips the policy. | It runs no tool. The lens unwraps before the engine. |
| An unwrap reaches a tool that the mandate does not give. | Unwrap only to a tool that the request offers. |
| The history differs from the answer, so the thinking block is lost. | Unwrap only the exact form. A mark on the id finds each unwrapped call. A test checks the Claude turn key. |
| A refine overlay changes a tool description, and the lens hides it. | Hide a tool only when its definition is the same as in the catalog. |
| A meta tool sends the model to `execute_tool` for a guided tool. | The lens notes the guided tools on the call. |
| A run with no `discover_tools` loses its hidden tools. | The lens acts only when all three meta tools are offered. |
| A hidden tool is not in the catalog. | Hide only catalog names. |
| The history rewrite changes between requests. | A pure function. A test rewrites twice. |
| Catalog text taints the run. | The meta tools carry no label. |
| `execute_tool` names `execute_tool`. | Never unwrap to a meta tool. Take off one extra wrapper only. |
| A peel eats a real input `{name, arguments}`. | Peel only when the schema takes no `arguments`. |
| `arguments` is not an object. | No unwrap. The tool returns the reason. |
| Masking sees `execute_tool` and not the real name. | The lens sits inside masking. |
| A built-in prompt names a hidden tool. | The core holds each such tool. A test checks it. |
| A typo in `catalog_keep`. | The config checks the form of each name. The start warns of a name with no tool. |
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
