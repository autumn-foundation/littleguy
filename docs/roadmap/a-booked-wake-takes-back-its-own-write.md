---
status: done
---

A booked wake takes back its own write: under `[reversibility] mode =
"enforce"`, `wake` books and cancels with no ask, and the card of a later
call that waits offers its undo. The undo of a booking cancels the wake,
and the undo of a cancel makes it wait again, inside the bounds of the
wakes. A mistake of the model reads as a refusal, not as an unknown
outcome. A Verus-proved kernel in `littleguy-core::wake_undo` picks each
step ([ADR: a booked wake takes back its own
write](../adr/a-booked-wake-takes-back-its-own-write.md))
