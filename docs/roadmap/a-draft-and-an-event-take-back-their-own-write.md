---
status: done
---

A draft and an event take back their own write: `mail_draft` and
`calendar_create` declare `Residue` and compensate. Each returns an undo
token with `Inverse::Discard`, the draft or the event as its target, and
the message id or the etag that the write left. The undo reads the target
and deletes it only while it is live at that version, with
`sendUpdates=none` for an event, and asks for an account when none is
connected. An invite reaches other people, so it moves to its own tool,
`calendar_invite`, which still waits for the owner. A Verus-proved kernel
in `littleguy-core::discard_undo`
([ADR: a draft and an event take back their own write](../adr/a-draft-and-an-event-take-back-their-own-write.md),
issue #477)
