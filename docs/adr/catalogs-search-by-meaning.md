# ADR: Catalogs search by meaning

## Status

Accepted, 2026-12-17. Mark asked for it: "mirror the tools into the store
like we do with skills". It amends ADR `tools-behind-a-catalog`, which
left search by the embedder for later (idea 9), and ADR
`skills-behind-a-catalog`. It builds on ADR 0050, which mirrors each
accepted skill into AletheiaDB.

## Context

`discover_tools` and `discover_skills` rank by words alone
(`littleguy_core::catalog::rank`). A word in the name counts two, and a
word of three letters or more in the description counts one. So a query
must share a word with the tool or the skill. "email someone" does not
find `gmail_send_message`, and "what is on my day" does not find a
calendar tool. A missed tool costs the model more rounds, or the model
gives up on it.

The store already holds what a search by meaning needs:

- Each accepted skill is a `Skill` node of the mirror, with an
  embedding (ADR 0050). `recall` finds it. `discover_skills` did not.
- The background fill embeds each node that waits, and a move to new
  embeddings takes the old vectors off (ADR
  `embeddings-fill-in-the-background`).

The tools had no node. The config is their record, and each load of the
config builds the catalog again.

## Decision

- **The mirror holds each catalog tool.** A new label, `Tool`, and a new
  kind, `Mirrored::Tool`, keep one node per version of a tool: its name,
  and its description as its text. The embedding reads the name, then the
  description, as for a skill. The tools of an owner live in their own
  scope, `<assistant scope>:tools`. So `recall` never shows a tool: no
  recall kind names the label.
- **Each load of the config mirrors the catalog in the background.**
  After the catalog is built, `mirror::ToolMirror` starts
  `reconcile_docs` over the catalog tools through `sprite_task::spawn`,
  so a Sprite does not pause in the middle of it (ADR 0051). The
  reconciles run one at a time. Each load takes the next number, and a
  reconcile that a later load superseded writes nothing. A reconcile reads
  the mirror and waits for the embedder before it writes, so without the
  order an old catalog could replace a new one. Only a new or a changed tool
  costs an embedder call. A tool that leaves the catalog ends in the
  mirror. The load never waits for the embedder (ADR
  `embeddings-fill-in-the-background`). It runs only with the catalog on,
  memory on, and the AletheiaDB store open and up.
- **`discover_skills` refreshes only the skills.** Before each search, it
  brings the `Skill` nodes level with the skills folder
  (`KnowledgeMirror::sync_skills`). It skips ideas, goals and scripts,
  so a discover call does not embed a changed idea.
- **A search by kind and scope.** `AletheiaStores::closest_docs` embeds the
  query once and asks the vector index for the nodes of one label. It
  keeps the current nodes of one scope with a score above zero, each name
  once, best first.
- **Words and meaning join in one score.** `littleguy_core::catalog::fuse`
  joins the word ranking and the first `MEANING_HITS` (10) names by
  meaning. The score of each item is `fused`:
  - Each list gives its first item `total + 1`, and one less to each
    later item.
  - An item whose name holds every query word gets `2 * total + 3` more.
    So a model that asks for a tool by its name gets it first.
  - An item in neither list, and not named, scores zero and stays out.

  `formal/verus/src/catalog.rs` proves the score: a match stays, a
  non-match leaves, and each named item beats each item that is not. A
  stable sort breaks ties by the word ranking, then the meaning ranking.
- **Only the closest names by meaning join.** An embedder gives most
  pairs of texts a score above zero. Without a cap, each query would
  match the whole catalog, and "No tool matches" would never show.
- **Words still work alone.** A query with no word lists the whole
  catalog, as before, and asks no embedder. A failed search, memory off,
  or a build without `aletheia` ranks by words alone.
- **One query keeps one order.** `discover::ByMeaning` keeps each answer
  for `CACHE_TTL` (60 s), by the words of the query, the names it ranked
  and a digest of the items, up to `CACHED_QUERIES` (64) queries. So the
  next page of a query lists the same order, and costs no embedder call.
  - A new tool or skill changes the names, and a changed description or
    skill body changes the digest. Either runs the search again.
  - A failed search and an empty answer are not kept. An empty answer may
    come from a mirror that is not level yet.
  - The time limit bounds an answer from a mirror that was part way
    through a reconcile or a fill.
  - A reload builds a new catalog with an empty cache.
- **The model reads one more hint.** The descriptions of the two discover
  tools now say to name what the tool does. This changes the tools block
  once, at the upgrade.

## Consequences

- A discover call with a query costs one embedder call the first time,
  about 100 to 300 ms on a remote embedder. A later page of the query
  reads the cache.
- Each catalog tool costs one embedding when it is new or changes. An
  MCP server with many tools costs one batch at the first load.
- Mirroring sends each tool description to the embedder of the owner.
  The model provider already reads those descriptions through
  `describe_tool`.
- An MCP server can fill its description to draw queries. The clip at
  connect (`MAX_DESCRIPTION_CHARS`) bounds it, and a named tool still
  comes first.
- The prompt cache holds: a discover result is a tool result. The tools
  block and the system prompt do not change between requests.
- The health page and the moves count the new label. The fill and a
  move to new embeddings embed it.
- The mirror keeps each old version of a tool, as it does for a skill.

## Planning

### Brainstorm

1. An in-memory index of the catalog, embedded at each load.
2. The mirror of AletheiaDB, as for skills. (Chosen.)
3. Replace the word ranking with the meaning.
4. Reciprocal rank fusion over floats.
5. A score in integers, with a bonus for a named item. (Chosen.)
6. One index of tools and skills, so `discover_tools` can name a skill.

Idea 1 embeds each tool again after each restart and keeps a second store
of vectors. Idea 2 reuses the fill, the versions, the health page and the
move, and Mark asked for it. Idea 3 loses exact names and works badly
with the hashing embedder. Idea 4 cannot be proved in the integers of
Verus. Idea 6 merges two catalogs that ADR `skills-behind-a-catalog`
keeps apart.

### Reverse brainstorm

| Risk | Counter |
|---|---|
| The load waits for the embedder. | The mirror runs in a spawned task. |
| A search shows a tool of another owner. | Each search keeps one scope. |
| A search shows a tool that left the catalog. | Only current nodes, and only names of the catalog now. |
| A search shows a core tool. | Core tools are not in the catalog, and names are checked against it. |
| Each query matches every tool. | Only the 10 closest names join. |
| Two pages of a query list two orders. | The answer stays in the cache by query. |
| A cached answer predates the mirror. | No empty answer is kept, a changed item changes the key, and an answer lasts 60 s. |
| Two quick loads reconcile in the wrong order. | One reconcile at a time, and a superseded load writes nothing. |
| A failed embedder breaks discover. | The words rank alone. |
| A tool shows in `recall`. | No recall kind names the `Tool` label. |
| The skill mirror lags the folder. | The search refreshes the skills first. |
