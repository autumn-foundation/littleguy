# ADR: Requests stick to a warm cache

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache` and
ADR `the-cache-is-measured-and-priced`.

## Context

A provider keeps a prompt cache on the machines that served a prefix. A
request that lands on a machine with a cold cache pays for its whole
prompt again, even when its prefix is byte for byte the prefix of the
request before it.

- **OpenRouter** sends each request to one of several providers of a
  model. Two requests of one conversation can go to two providers, and
  the second misses the cache of the first. OpenRouter documents a body
  field `session_id`, of at most 256 characters. Requests with one
  `session_id` go to the provider that holds their cache.
- **OpenAI** caches a prefix by itself. OpenAI documents a body field
  `prompt_cache_key`. Requests with one key and a shared prefix go to a
  warm cache.
- **The approval reviewer** (ADR 0037) sends the owner's words and the
  call in one JSON user message. A `json!` object sorts its keys, and
  `call` sorts before `owner_messages`. So each new call changed the
  brief from its first field on, and a provider that caches a prefix by
  itself matched no more than the system text.

The adapter sent no routing field. The two fields are free: neither
changes the prompt, the answer or the price of a token.

## Decision

- **One key per model and Tier 0.** `openai::cache_key` is `lg-` and the
  first 16 hex digits of the SHA-256 of the model, a NUL byte and Tier 0.
  Tier 0 is the text of the leading system messages before the memory
  snapshot: the owner profile, the system text and the skill listing.
  `prefix::split_snapshot` makes the cut, so the key and the prefix mark
  cut at one place. A request with no Tier 0 gets no key.
- **The key holds no prompt text.** A provider log shows a short hash and
  nothing of the prompt.
- **OpenRouter gets `session_id`.** Each live request with a key carries
  it, on every vendor, since the field only routes.
- **OpenAI gets `prompt_cache_key` at the URL of OpenAI only.** A server
  that copies the API, such as a local one, may refuse a field it does
  not know. So a request to any other base URL gets no field.
- **The ChatGPT plan gets a `session-id` header and `prompt_cache_key`**
  (added 2026-12-27). Both hold the same key. The Codex client of OpenAI
  says that ChatGPT takes cache affinity from the `session-id` header, and
  other clients of the plan report few hits with the body field alone. The
  preview limits of the plan do not list `prompt_cache_key` as an
  unsupported field. A relay must pass the header on (zerg ADR
  `model-keys-sealed-in-san-mateo`).
- **Live calls only.** `OpenAiModel::chat` and `chat_stream` add the
  field. The shared `OpenAiModel::body` stays as it was, because the batch
  model reuses it. A batch runs where the provider likes, and the batch
  book keys each request by the digest of its body. A key there would
  change the digest of each booked batch for nothing.
- **The reviewer brief keeps the owner's words first.** A struct with
  `#[derive(Serialize)]` writes `owner_messages`, then `call`, and in the
  call the tool, then the arguments. The words stay in the user message.
  The reviewer reads them as the owner's words, not as its own rules, so
  they never move into a system block.

## Consequences

- A chat and a tick of one model share one key, since they share Tier 0
  (ADR `a-tick-shows-the-chat-tools`). They go to one OpenRouter provider
  and to one OpenAI cache.
- A memory edit and a new message keep the key. A change of the model,
  the owner profile, the system text or the skill listing changes it. The
  cache of the old prefix is of no use then, so the new key loses
  nothing.
- All the requests of one owner and model share one key. A side call
  with its own system text, such as the reviewer, gets a key of its own.
- The field routes. It does not promise a hit. A request that goes to
  another machine all the same writes the cache again, as before this
  change.
- In one night of fleet telemetry before the plan got its key, `autumn-coder`
  read 6% of 9.0 million input tokens from the cache on the plan. An agent
  on OpenRouter, which had its key, read 91%.
- The reviewer brief of a new call now shares the owner's words with the
  brief before it. A provider that caches by itself reads them from the
  cache when the words are long enough to cache.
- The Claude adapter needs no field. The Claude API keeps its cache by
  the prefix itself.
