---
status: done
---

The cache is measured and priced: each Claude call gets a cost from
littleguy's own rate table, with the exact split of five-minute and
one-hour cache writes, and the ledger records it. Each model span and the
`lg.model.cache.tokens` metric hold the cache reads and writes, and a
first-party request asks the API why its cache missed
([ADR: the cache is measured and priced](../adr/the-cache-is-measured-and-priced.md))
