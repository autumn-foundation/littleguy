---
status: done
---

Catalogs search by meaning: the mirror of AletheiaDB holds each catalog
tool, as it holds each skill. `discover_tools` and `discover_skills` rank
by meaning and by words, so "email someone" finds a mail tool whose name
and description share no word with it. A tool whose name holds each query
word still comes first, and Verus proves the score
([ADR: catalogs search by meaning](../adr/catalogs-search-by-meaning.md)).
