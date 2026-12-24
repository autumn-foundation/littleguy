---
status: done
---

A note takes back its own write: `note` is the first tool of `lg` that
compensates. Each write and delete of a note raises a version that
outlives the note. A captured call writes only at the version that its
capture read, keeps the prior text under its forward key, and returns an
undo token that holds refs only. Its compensation restores the prior text
at the version after the write, fences a late write at the version before
it, and gives `Conflict` at any other version. The engine conformance kit
proves the fence over a real store, in feature `notes`. A Verus-proved
step kernel in `littleguy-core::note_undo`
([ADR: a note takes back its own write](../adr/a-note-takes-back-its-own-write.md),
issue #476)
