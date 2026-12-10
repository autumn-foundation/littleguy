# ADR: A frozen prefix for the cache

## Status

Accepted, 2026-12-09. Mark sent a research finding: KV-cache cost and
context rot both call for a frozen Tier-0 prefix and episodic
compaction. This ADR maps the recipe of that finding onto littleguy,
builds the one part that littleguy lacked in its Claude adapter, and
names what is left.

## Context

The finding measures two costs:

- **The cache.** A static prefix of system text, tools and skills that
  stays the same saves 41 to 80% of the cost of an agent. A prefix that
  changes pays for the whole request again.
- **Context rot.** Recall drops in a long window even when retrieval is
  perfect, and compliance falls as the rules grow.

Its recipe has five parts. littleguy already does most of them:

| Part of the recipe | littleguy today |
|---|---|
| A frozen Tier 0 | The owner profile goes first (ADR 0066). The clock line goes in each message, not in the system prompt (ADR 0065). The engine reads the memory snapshot once per segment. |
| Skill bodies as tool results | The system prompt lists only the name and summary of each skill. `load_skill` returns a body as a tool result (ADR 0024). |
| Mask old tool payloads | Not done here (ADR `old-tool-results-are-masked` adds it). A context reset drops the tool results of an op (ADR 0043), and the engine bounds each result to about a sixth of the request cap. |
| A recap that keeps state | `save_progress` notes survive a reset (ADR 0043). |
| Overwrite dated facts | The `memory` tool replaces and removes entries, and the nightly pass rewrites the blocks. |

One gap is in the Claude adapter. The engine builds one system prompt:
the system text, then the skill listing, then the memory snapshot. The
adapter sent it as one string, with only the automatic breakpoint at the
end of the request. The memory snapshot changes after each memory edit.
So each edit made the next op miss the cache for the tools, the profile,
the system text and the skills, and for the whole conversation after
them.

## Decision

- **The system prompt goes in two blocks.** The first block holds
  everything before the memory snapshot: the owner profile, the system
  text and the skill listing. It carries a `cache_control` breakpoint.
  The snapshot follows in a block of its own, with none.
  `claude::system_blocks` makes the split.
- **The last memory head starts the snapshot.** The engine always appends
  the snapshot last, and each of its heads starts with
  `claude::MEMORY_HEAD`. A test renders a snapshot with the engine and
  checks the head, so an engine upgrade that moves it fails the test.
- **The automatic breakpoint stays.** It still caches the growing
  conversation. The two breakpoints use two of the four that the API
  allows.
- **The turn key does not change.** It hashes the system text, not the
  blocks, so a thinking block saved before this change still replays.

## Consequences

- A memory edit now misses the cache only from the snapshot on. The tools
  and Tier 0 read from the cache at about a tenth of the input price.
- A prompt with no snapshot is one block with the breakpoint. A prompt
  that is all snapshot is one block with none. Blank lines before a
  snapshot that has no text before it drop out.
- A Tier 0 under the minimum length that a model caches gets no cache
  entry. The API then ignores the breakpoint. It does not fail.
- The OpenAI adapter needs no change. OpenAI and OpenRouter cache a
  prefix of the request by themselves, and the snapshot is already last.
- The breakpoint keeps the default lifetime of five minutes. A tick an
  hour apart still writes the cache again. A longer lifetime costs more
  per write, so it waits for a measure of the hit rate.
- Masking old tool payloads stays open here. A mask that moves on each
  request would break the cache that this ADR keeps. ADR
  `old-tool-results-are-masked` builds one that moves only when a message
  ends.
