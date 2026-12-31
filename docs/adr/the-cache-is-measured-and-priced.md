# ADR: The cache is measured and priced

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache`,
whose amendment "Tier 0 stays for an hour" says that the hit rate is not
measured yet. This ADR measures it, and it prices each Claude call.

## Context

- **No Claude call had a price.** `ClaudeModel` did not implement
  `AgentModel::cost_usd_micros`. So the cost ledger counted each Claude
  call as unpriced, the reply of an op carried no cost, and `lg spend`
  showed only a floor. The cost budgets of the engine summed nothing.
- **The engine cannot price the hour.** The engine has a rate table of
  its own in `anthropic::wire`, but it prices from `TokenUsage` alone.
  That usage holds one count of cache writes. A five-minute write costs
  1.25 times the input price, and a one-hour write twice. Tier 0 is a
  one-hour write by default (ADR `a-frozen-prefix-for-the-cache`), so a
  price from the usage alone is short.
- **No one saw the cache.** The spans and metrics of a model call held the
  input and output tokens only. No one could tell a warm cache from a cold
  one, or say why a request missed.
- **The economics in the docs were off.** They said that a read costs a
  tenth of the input price. On Opus 5.5, the default model, a read costs
  0.05 times the input price.

## Decision

- **littleguy keeps its own rate table.** `littleguy_models::price` holds
  the rates of Opus 5.5, Opus 5, Sonnet 5.5 and Fable 5.2, with a
  five-minute and a one-hour write rate each. It matches the bare model
  name: it cuts a `+effort:...` suffix of a model id and a `-YYYYMMDD`
  date. A model it does not know has no price, so the ledger counts the
  call as unpriced, as before.
- **Each call is priced with its exact split.** `claude::cache_writes`
  reads `usage.cache_creation.ephemeral_5m_input_tokens` and
  `ephemeral_1h_input_tokens`. With no split, each write is a five-minute
  write. `TokenUsage` keeps its totals as before.
- **The adapter keeps the cost of each recent call.** The engine asks for
  the cost by the usage alone. So `ClaudeModel` prices each call when it
  finishes and keeps the cost in a bounded map, by the four token counts.
  `cost_usd_micros` reads the map. A usage the model did not see gets the
  rates of the model with every write at the five-minute rate. The math
  saturates.
- **A fallback is priced at the rates of the model that answered.** The
  server-side fallback can answer with another model. The `model` of the
  response body sets the rates. A model the table does not know leaves
  the call unpriced; it does not take the rates of the model that was
  asked.
- **The wrappers forward the cost.** The owner profile, the masking, the
  recap and the span wrapper each delegate `cost_usd_micros` to the model
  they wrap. A daemon test checks that a Claude turn reaches the ledger
  with its cost.
- **Each request asks why the cache missed.** On the first-party endpoint
  only, the body carries `"diagnostics": {"previous_message_id": ...}`. A
  proxy may refuse a field it does not know, so another endpoint gets
  none. `ClaudeModel::diagnostics` turns it on or off by hand. The id is
  the response id of the newest assistant turn of the request. The model
  keeps the id of each response in a bounded map. The key is the model,
  Tier 0 and the text and tool-call blocks of the answer. It is looser
  than the turn key of the thinking replay on purpose: the next op masks
  old tool results and moves the memory snapshot, and the answer must
  still find its id there. Two equal answers in one Tier 0 share a key,
  and the later id wins. The first turn and a turn from before a restart
  send `null`.
- **The reason goes to the log and the span.** `claude::cache_miss_reason`
  reads `diagnostics.cache_miss_reason.type` from a plain body or from
  `message_start` of a stream. The adapter logs it under the target
  `lg::cache` with the missed tokens, and records it on the span of the
  call as `lg.cache.miss_reason`. `previous_message_not_found`,
  `unavailable` and `null` say nothing about the request, so they are
  not recorded.
- **The span and a metric hold the cache tokens.** The span of each model
  call records `gen_ai.usage.cache_read.input_tokens` and
  `gen_ai.usage.cache_creation.input_tokens`, as the GenAI semantic
  conventions name them. The histogram `lg.model.cache.tokens` records the
  reads and the writes of each call, with `lg.cache.kind` `read` or
  `write`. `gen_ai.client.token.usage` stays as it was: its input count
  holds the cached tokens already, so a cache count there would count
  twice. The hit rate is the sum of the reads over the sum of the input.
- **OpenRouter reports its writes too.** `openai::parse_response` reads
  `usage.prompt_tokens_details.cache_write_tokens` into
  `cache_write_tokens`. The batch path shares the parser.

## Consequences

- A Claude reply carries a cost, and `lg spend` shows it. The ledger
  takes no `=` in a model id, so it recorded the default model, whose id
  was `claude-opus-5-5+effort=high+fallbacks=default`, as `unknown`. The
  settings have a `:` now, so the ledger keeps the name (ADR
  `a-side-thread-shows-its-cost`).
- The rate table is ours. A price change or a new model needs an edit of
  `price.rs`. A model missing from the table is unpriced, never priced
  wrong.
- The cost map and the id map live in memory only. A restart loses them.
  The next call of a conversation then sends `null`, and a cost asked for
  after many other calls falls back to the five-minute rate.
- Two calls with the same four token counts share one entry of the cost
  map. The second one wins. The cost of the first can then be off by the
  difference of the two splits.
- The diagnostics do not change the cached prefix. They name the cause of
  a miss, so a change that breaks the cache shows up in the traces.
