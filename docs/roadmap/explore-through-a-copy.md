---
status: next
---

More `explore` views, each an engine of AletheiaDB that reads every
node or the whole index. Such an engine runs on a throwaway copy of the
current entries that the call asks for, so ended versions and nodes of
other kinds do not crowd its answer. `themes` groups the memory into its
main themes with Cartographer. `related`, `drift`, `changes`, `trail`
and `unlinked` follow, one per PR
([ADR: explore through a copy](../adr/explore-through-a-copy.md)).
`audit` needs no copy, and runs on the store
([audit-the-ends](audit-the-ends.md)).
