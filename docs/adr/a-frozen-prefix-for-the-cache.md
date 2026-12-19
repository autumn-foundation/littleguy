# ADR: A frozen prefix for the cache

## Status

Accepted, 2026-12-09. Amended 2026-12-09: Claude and Qwen on OpenRouter
get cache marks too. Amended 2026-12-10: Tier 0 stays in the cache for
an hour. Mark sent a research finding: KV-cache cost and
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
  and Tier 0 read from the cache at 0.05 times the input price on Opus
  5.5, the default model, and at a tenth or less on the other models.
- A prompt with no snapshot is one block with the breakpoint. A prompt
  that is all snapshot is one block with none. Blank lines before a
  snapshot that has no text before it drop out.
- A Tier 0 under the minimum length that a model caches gets no cache
  entry. The API then ignores the breakpoint. It does not fail.
- OpenAI needs no mark. It caches a prefix of the request by itself, and
  the snapshot is already last. So do DeepSeek, Grok, Moonshot, Z.AI and
  Gemini 2.5 or later on OpenRouter.
- The breakpoint kept the default lifetime of five minutes at first. The
  amendment "Tier 0 stays for an hour" below makes it one hour.
- Masking old tool payloads stays open here. A mask that moves on each
  request would break the cache that this ADR keeps. ADR
  `old-tool-results-are-masked` builds one that moves only when a message
  ends.

## Amendment: Claude and Qwen on OpenRouter

The OpenRouter route sent no `cache_control` mark at all. OpenRouter
documents that Anthropic and Alibaba (Qwen) cache only at a mark. So
Claude on OpenRouter cached nothing, not even the conversation, and each
request paid for its whole prompt. The batch mode of unattended turns
goes through the same route (ADR `unhurried-turns-go-by-batch`).

- `openai::cache_marks` picks the marks from the provider and the vendor
  of the model. OpenRouter with an `anthropic/` model gets the prefix mark
  and the top-level mark. OpenRouter with a `qwen/` model gets the prefix
  mark only, because OpenRouter lists the top-level mark for Anthropic
  and not for Alibaba. A leading `~` alias counts as its vendor.
- The prefix mark joins the leading system messages into one, with the
  content blocks of `prefix::system_blocks`. The split moved from the
  Claude adapter to `prefix.rs`, so a build with only `openai` has it.
- Every other vendor and every OpenAI-compatible server gets the request
  as before. OpenRouter does not document what a vendor that caches by
  itself does with a mark, so the adapter sends none there.
- A Qwen conversation still pays for the turns after the system prompt on
  each request. A mark on the last message would cache them. That waits
  for a measure of how much Qwen littleguy runs.

## Amendment: Tier 0 stays for an hour

A cache entry of the default kind lives five minutes after the last
request that read or wrote it. An owner who reads an answer, thinks and
writes back often takes longer than that. So the next message missed the
cache for the tools and Tier 0, and wrote them again at 1.25 times the
input price.

- **The prefix mark asks for one hour.** `prefix::CacheTtl` names the
  lifetime, and `system_blocks` puts `"ttl": "1h"` in the mark of the
  Tier 0 block. The default is one hour.
- **The conversation mark stays at five minutes.** The API needs each
  one-hour mark before each five-minute mark, and the system prompt comes
  before the messages. The conversation changes on each turn, so an hour
  buys it little. ADR `the-conversation-is-cached-across-messages` later
  marks the opening of each op for `prefix_cache_ttl`, so the next op
  reads the conversation through it. The top-level mark stays at five
  minutes, and a one-shot request no longer carries it.
- **`[model] prefix_cache_ttl` picks the lifetime**, `1h` or `5m`, as
  does `--prefix-cache-ttl` and `LG_PREFIX_CACHE_TTL`. The config wins
  over the flag, as for each key of `[model]` (ADR 0060). A change needs
  a restart, as for the rest of `[model]`. `5m` sends the mark as before,
  with no `ttl`.
- **Claude only.** The Claude adapter and Claude on OpenRouter send the
  hour. OpenRouter documents the `ttl` for Anthropic and not for Alibaba,
  so Qwen keeps the five-minute mark whatever the setting says. OpenAI
  and the vendors that cache by themselves get no mark at all.

The cost: a one-hour write costs 2 times the input price, against 1.25
for five minutes. A read costs 0.05 times the input price on Opus 5.5,
the default model, and a tenth or less on the other models. So one write
of an hour costs 0.75 of the input price more than a write of five
minutes, and each call that comes more than five minutes and less than an
hour after the last one saves 1.2 on Opus 5.5 (1.15 or more elsewhere).
One such call pays for the hour. An owner who writes once an hour and no more pays 0.75 extra
for each write, and `5m` is the better setting there.

The heartbeat ticks every 60 minutes by default. An entry lives one hour
from the start of the last request that read it. A tick that starts more
than an hour after the last model call of the tick before misses it.
Ticks 60 minutes apart sit on that edge: a tick of several calls keeps
the entry a little past the next tick, and a tick of one call does not.
A heartbeat of 55 minutes or less keeps Tier 0 warm between ticks. This amendment
does not change the default interval: a tick that reads the cache also
pays for the hour of each write.

Correction, 2026-12-10: a tick kept Tier 0 warm for the chats only with
`[compaction]`. With no `[compaction]`, a tick got no memory tool, so its
tools differed from the tools of a chat at byte 0. A tick then kept warm
only the entry of the ticks. ADR `a-tick-shows-the-chat-tools` gives a
tick the tools of a chat, so the claim holds with or without
`[compaction]`.

The hit rate is measured now (ADR `the-cache-is-measured-and-priced`).
Each model span records `gen_ai.usage.cache_read.input_tokens` and
`gen_ai.usage.cache_creation.input_tokens`, and `lg.cache.miss_reason`
when the API says why a request missed. The histogram
`lg.model.cache.tokens` holds the reads and writes of each call by
`lg.cache.kind`. The ledger prices each Claude call with its exact split
of five-minute and one-hour writes.

The turn key now hashes the tools and the model too (ADR
`the-turn-key-binds-tools-and-model`), so the thinking blocks saved
before that change miss once.

The memory snapshot no longer ends the system prompt of the Claude
adapter on a model that takes a system message in the middle of the
messages (ADR `the-memory-snapshot-follows-the-message`). It goes in a
system message after the opening of the op, and the system prompt holds
Tier 0 alone. OpenAI, OpenRouter and the older Claude models keep the two
blocks of this ADR.

The OpenAI adapter now routes each live request to a warm cache: a
`session_id` on OpenRouter and a `prompt_cache_key` at the URL of OpenAI,
from a hash of the model and Tier 0 (ADR
`requests-stick-to-a-warm-cache`).
