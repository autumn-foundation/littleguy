---
status: done
---

The owner undoes a step from an approval: `[reversibility] mode =
"enforce"` starts. While a call waits, its card lists the earlier steps
of the op that an undo can still take back. "Undo back to here" on
Discord, Slack and the web, and `lg undo <call>`, take the op back to
before a step. `lg reconcile` answers a call with an unknown outcome, and
`lg reversibility clear` trusts a demoted tool again. A Verus-proved
kernel in `littleguy-core::undo_reach` decides which steps a card offers
([ADR: the owner undoes a step](../adr/the-owner-undoes-a-step.md),
issue #478)
