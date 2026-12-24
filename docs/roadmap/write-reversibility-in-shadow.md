---
status: done
---

Write reversibility in shadow: `[reversibility] mode = "shadow"` opts the
assistant in to the reversibility kernel of the engine, which records the
class of each tool call and counts what the gate of `enforce` would ask
and deny, with no decision changed. `lg reversibility` and the
Reversibility page show the counts and the share of the calls that
`enforce` would have stopped. `enforce` was refused at start
until [the owner undoes a step](the-owner-undoes-a-step.md). The
`reversibility` cargo feature, a Verus-proved share kernel in
`littleguy-core::reversibility`
([ADR: write reversibility in shadow](../adr/write-reversibility-in-shadow.md),
issue #475)
