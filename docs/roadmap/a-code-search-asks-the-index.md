---
status: done
---

The index reflex: a `grep`, `rg` or `git grep` for a symbol in `run_code`
with `project` gets a short note from the shared index beside its result:
where the symbol is, who calls it, which tests reach it and how many
failures are on record. A search for plain text stays as it is. `run_code`
gets a span and metrics too, and each search that the reflex met has one
log line ([ADR](../adr/a-code-search-asks-the-index.md))
