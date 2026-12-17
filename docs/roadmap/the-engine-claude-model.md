---
status: planned
---

The Claude adapter of `littleguy-models` moves to the engine
`anthropic::ClaudeModel`. It waits for engine hooks for the cache marks,
the output cap, the cache diagnostics, the pricing of the model that served
the turn, the turn replay rules and the resend
([ADR: the cache is measured and priced](../adr/the-cache-is-measured-and-priced.md)).
