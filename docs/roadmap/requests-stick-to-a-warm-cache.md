---
status: done
---

Requests stick to a warm cache: each live OpenRouter request carries a
`session_id`, and each request to OpenAI a `prompt_cache_key`, from a hash
of the model and Tier 0. So the requests of one prefix go to the provider
that holds its cache. The approval reviewer puts the owner's words before
the call, so a provider that caches by itself matches them across reviews
([ADR: requests stick to a warm cache](../adr/requests-stick-to-a-warm-cache.md)).
