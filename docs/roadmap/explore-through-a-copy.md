---
status: next
---

More `explore` views, each an engine of AletheiaDB that reads every
node or the whole index. Such an engine runs on a throwaway copy of the
current entries that the call asks for, so ended versions and nodes of
other kinds do not crowd its answer. `themes` groups the memory into its
main themes with Cartographer, and `related` ranks the entities that
share neighbours with Prophet
([related-through-shared-entities](related-through-shared-entities.md)).
`drift` follows a topic over time with Kairos, Aura and Thermos
([drift-of-a-topic](drift-of-a-topic.md)). `unlinked` finds memories
close in meaning that nothing ties, with Wormhole
([unlinked-memories](unlinked-memories.md)). `trail` remains, in its own
PR ([ADR: explore through a copy](../adr/explore-through-a-copy.md)).
`audit` and `changes` need no copy, and run on the store
([audit-the-ends](audit-the-ends.md),
[changes-between-two-times](changes-between-two-times.md)).
