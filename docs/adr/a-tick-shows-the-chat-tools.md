# ADR: A tick shows the tools of a chat

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache` and
corrects one claim of its amendment "Tier 0 stays for an hour".

## Context

A provider cache matches a request from its first byte, in the order
tools, system, messages. So the tools are the head of every cached
prefix.

The engine builds the tools of a turn in `AgentHarness::turn_tools`. Its
built-in tools come first, and the memory tool is the first of them
(`builtins_labelled`). It adds that tool only when the run has a memory
scope. A chat has one, so a chat sends `memory` at `tools[0]`.

A tick has a memory scope only when it may write memory. The daemon lets
a tick write memory for its progress notes under `[compaction]` (ADR
0043) and for a clean-up tick (ADR `memory-makes-room`). With no
`[compaction]`, a heartbeat, a follow-up or a reflection tick gets no
memory tool. Its tools then start with the next tool, and they differ
from the tools of a chat at byte 0. A tick and a chat shared no cache,
not even Tier 0. Each tick wrote the tools and Tier 0 again for itself,
and the next chat wrote them again for the chats.

The amendment "Tier 0 stays for an hour" of ADR
`a-frozen-prefix-for-the-cache` says that a heartbeat of 55 minutes or
less keeps Tier 0 warm between ticks. That held for the chats only with
`[compaction]`. With no `[compaction]`, a tick kept warm only the entry of
the ticks.

A second, smaller break sat in the MCP tools. A server lists its tools in
the order it likes. littleguy kept that order. A server that listed its
tools in a new order after a restart changed the tools of every request,
and the next request missed the whole cache.

## Decision

- **A tick shows the memory tool of a chat.** A model wrapper,
  `same_tools`, puts the definition of the engine memory tool first in
  each request that has tools, a memory snapshot in its system text and
  no tool named `memory`. The definition
  is `autumn_harvest_agent::memory::MemoryTool::definition()`, the same
  name, description and schema that the engine sends for a chat. So the
  tools of a tick equal the tools of a chat byte for byte. A request with
  no tools, such as a consolidation pass, and a request that has the
  memory tool already go on as they are, with no copy. So does a run with
  no memory scope, such as a research source run: the engine gives it no
  snapshot, its prompt shares nothing with a chat, and the tool would
  only cost it a step.
- **The wrapper sits next to the provider model.** It wraps the main
  model and the batch model, under the owner profile and under every
  other wrapper that reads a request. So the steady window, the mask and
  the recap see the request as the engine built it, and the provider sees
  the tools as a chat sends them.
- **Only with a memory store.** With memory off, a chat has no memory
  tool either, so the daemon leaves the wrapper out.
- **The tool does not run in a tick.** The engine keeps its read-only
  default for unattended runs, and this ADR does not change it. A tick
  with no memory scope has no memory tool in its built-in tools. The
  engine reserves the name `memory` when it has a store, so no app tool
  can take it. A call to `memory` in such a run finds no tool:
  - a read-only tick refuses it in the decision, with "this run may only
    call known tools" (`ToolRules::read_only`);
  - a tick that may write its workspace (ADR
    `a-tick-writes-its-workspace`) refuses it at the call, with "unknown
    tool".

  Either way, the tool writes nothing, and the model reads the refusal as
  a tool result. A run under a mandate that does not name `memory` sees
  the tool too, and the engine refuses its call as outside the mandate.
- **The MCP tools of a server go in name order.** `Connection::tools`
  sorts the listed tools by their server name before it names them, so
  the choice between two tools with one name does not depend on the list
  order. It then sorts the kept tools by the name that the model sees.
  The servers keep their config order.

## Consequences

- A tick and a chat share the cache of the tools and Tier 0. A tick
  within the lifetime of the prefix keeps the entry warm for the next
  chat, and a chat keeps it warm for the next tick.
- A tick shows a tool that it cannot run. A model that calls it in a tick
  spends one step and reads a refusal. The read-only snapshot head of the
  engine tells a tick that the run has no `memory` tool and cannot edit
  its notes. The tools now show one, so the two disagree. The head and the
  refusal both keep the model off the tool. The head is engine text, so
  littleguy leaves it as it is.
- The thinking replay hashes the tools (ADR
  `the-turn-key-binds-tools-and-model`). A tick now hashes the memory tool
  too, so the turns that a tick kept before this change miss once.
- An MCP server whose tools came in another order than by name changes
  the tools of each request once, at the first start with this change.
- The test `a_tick_sends_the_tools_of_a_chat` runs a chat and a tick on
  the daemon with no `[compaction]` and compares the tools of the two as
  `claude::request_body` sends them. A new difference between the tools
  of a chat and of a tick fails it.
