---
status: done
---

Tier 0 stays for an hour: the cache mark of the frozen prefix asks for a
one-hour lifetime on Claude, direct or on OpenRouter, so an owner who
answers minutes apart reads Tier 0 from the cache in place of writing
it again. `[model] prefix_cache_ttl = "5m"` keeps the old lifetime
([ADR: a frozen prefix for the cache](../adr/a-frozen-prefix-for-the-cache.md))
