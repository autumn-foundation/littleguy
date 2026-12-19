# ADR: OpenRouter reports its cost

## Status

Accepted, 2026-12-18. It follows ADR `the-cache-is-measured-and-priced`,
which priced each Claude call and left every other model unpriced.

## Context

- **No OpenRouter call had a price.** `OpenAiModel` and `BatchModel` did
  not implement `AgentModel::cost_usd_micros`. So the cost ledger counted
  each of their calls as unpriced. The fleet runs on OpenRouter models,
  such as `google/gemini-4-neon`. So `lg spend` and the Spend page of zerg
  showed `$0.00+` for every agent and window, while the token counts were
  right.
- **OpenRouter knows the price.** Each response, plain, streamed or in a
  batch row, carries `usage.cost`: the charge of the call in US dollars.
  It holds the batch discount and the cache rates of the vendor that
  served the call. A rate table of our own could not keep up with the
  models and the routes of OpenRouter.
- **A call with a key of the owner at the vendor (BYOK)** is billed twice.
  `usage.cost` holds the fee of OpenRouter, and the vendor bills
  `usage.cost_details.upstream_inference_cost`.

## Decision

- **The adapter reads the reported cost.** `openai::reported_cost` reads
  `usage.cost` in millionths of a dollar, rounded to the nearest. A BYOK
  call adds the upstream cost. A BYOK call with no upstream cost, a cost
  that is not a number, and a negative cost have no price.
- **The adapter keeps the cost of each recent call,** as the Claude
  adapter does: in a bounded map, by the four token counts of the call.
  `cost_usd_micros` reads the map. A call with no reported cost removes
  the entry for its counts, so an older call never lends it a price.
- **A batch shares the map of its live model.** `BatchModel` prices the
  row of its batch through the live model, and a call that goes live
  lands there too. `BatchModel::cost_usd_micros` reads that map.
- **The request does not change.** OpenRouter sends the usage with its
  cost by default, in the last chunk of a stream too. So the body, the
  batch digest and the cache key stay as they were.
- **Other servers stay unpriced.** OpenAI and a local server report no
  cost, so their calls stay unpriced, as before. A ChatGPT plan has no
  price per call.

## Consequences

- A new OpenRouter call reaches the ledger with its cost, and `lg spend`
  and the Spend page of zerg show it.
- The ledger keeps its old rows. A call before this release stays
  unpriced, so a window that reaches back before the upgrade stays a
  floor, with a `+`, until `[runs] keep_days` drops those rows.
- The cost map lives in memory only, as the Claude one does. The engine
  asks for the cost right after the call, so a restart loses nothing that
  it still needs.
- Two calls with the same four token counts share one entry. The newer
  one wins.
