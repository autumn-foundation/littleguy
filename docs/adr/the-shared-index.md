# ADR: The shared index

## Status

Proposed, 2026-12-07. Mark: "A shared egregore index so that all agents
get code/agent/log/project coordination intelligence." Nothing here is
built. zerg ADR `a-shared-index` runs the index, and egregore ADR 0008
`a-served-index` serves it. This ADR is what `lg` does with it.

## Context

Each `lg` keeps its own memory: notes, episodes and the knowledge mirror
in AletheiaDB (ADR 0047, ADR 0050). That memory is private to one agent.
A coding agent of the same owner does not see it, so it explores the
same code again, tries an approach that another agent saw fail, or
changes a function that another agent changes on its own branch.

zerg runs one egregore index per owner and serves it as two MCP servers
in the config of each agent: `index-read` (effect `read_only`) and
`index` (effect `write`). zerg writes the servers. `lg` needs no new
transport: an MCP server of zerg is already a server of the config
(zerg ADR 0012).

Two things are still missing on the `lg` side:

1. The model does not know when to ask. A tool that the model forgets
   is worth nothing, and a benchmark of "did it build" cannot show that.
2. zerg measures what the index changes (cost, re-exploration, repeated
   failures, conflicts, blast radius recall). It reads that from the
   spans that `lg` sends (ADR `opentelemetry`). Today a span says which
   tool ran, but not which file of a project it read.

## Decision

- **A bundled skill `shared-index`** (ADR 0024) tells the model
  when to use the index in a project:
  - before an edit: `blast_radius` on the symbols or files it plans to
    change, and `failure_history` on the same handles,
  - before it reads a file to learn the code: `brief` or `search_code`,
  - after an approach fails: `record_failure`, with the error and the
    handle,
  - when it learns something that a later session needs:
    `record_observation`, with at least one evidence link,
  - before `propose_branch`: `blast_radius` on the branch range, and a
    run of the tests that it names.
  zerg turns the skill on with the `index` servers. Without them it does
  nothing.
- **Index memory is not own memory.** A row from the index never enters
  the memory block, and reflection never copies one into a note. The
  index has its own trust classes and its own author on each row, and a
  note would erase both. The model cites the record ID instead.
- **Heartbeats read, and write with caps.** `index-read` is `read_only`,
  so a tick can call it. Writes in a tick go through
  `[tools.tick_calls]` (ADR `a-tick-calls-named-tools`), with the caps
  that zerg writes.
- **A project read tool.** `project_read` (feature `projects`) reads a
  file or a line range of a project checkout, with no `run_code` call.
  It is cheaper than a run, and its `execute_tool` span carries the
  attribute `lg.project.path`. zerg counts re-exploration from it. A
  file that code inside `run_code` reads is not counted. The skill
  prefers `project_read` for reading, so the count stays useful.
- **Run spans carry the outcome.** The root span of a run gets
  `lg.run.outcome` (`done`, `failed`, `cancelled`) and `lg.session`.
  zerg builds the agent-run feed of the index from these, with no
  prompt or tool text.
- **`propose_branch` names its base.** The proposal carries the base
  commit, so zerg can compute the blast radius of `base..head` for the
  inbox.

## Options

| Option | Result |
|---|---|
| Mirror the index into each agent's own memory | Rejected. Copies go stale, and the trust class and author of each row would be lost. |
| An `lg` client of egregore, with no zerg | Rejected. The token and the store would be on each Sprite, and an agent could pick another owner's index. |
| A skill and spans only | Accepted. zerg serves the index, and `lg` only learns to use it and to report what it did. |

## Consequences

- An agent of an owner sees what other agents of that owner learned,
  with the source of each fact, and the blast radius of a change before
  it makes it.
- An `lg` without zerg is unchanged: no index servers, no skill.
- `project_read` and the run attributes ship with `projects`, so they
  wait for ADR `coding-in-a-project`.
