# ADR: A booked wake takes back its own write

## Status

Proposed, 2026-12-24, by the Nova persona run. It waits for Mark. It
builds the next candidate of ADR `a-note-takes-back-its-own-write`, for
the load that ADR `the-owner-undoes-a-step` names.

## Context

Under `[reversibility] mode = "enforce"`, the owner can undo a step of an
op while a later call waits. The engine asks before each write that no
undo takes back. `wake` was such a write: it read as `(internal,
irreversible)`. This had three effects:

- Each booking and each cancel asked the owner, also "look at the deploy
  in ten minutes" in a chat, and on a tick.
- An approval of it ended the undo of every step before it.
- A mistake of the model, such as a missing `in_minutes`, gave an error
  of kind `Tool`. The engine reads that kind as an unknown outcome. It
  then holds the next `wake` call until the owner says what happened.

A wake is a row in `memory.db`, and littleguy controls each write to it.

## Decision

- **`wake` compensates.** It becomes a struct tool, in feature
  `followups`. It declares `Residue` and `compensates()`. Its name,
  effect, input and answers stay as they were. No config.
- **The token.** Its target is `wake:<id>`. A booking has
  `Inverse::Discard`. A cancel has `Inverse::Native` with whether it
  cancelled a wake. The text of the wake stays out of the token.
- **The undo of a booking** cancels the wake while no tick ran after it.
  This also takes a due wake that still waits. The tool itself refuses
  to cancel a due wake, so that no tick can leave its own chain (issue
  #132). Only the owner asks for an undo, so that rule does not apply. A
  wake that ran gives `Conflict`.
- **The undo of a cancel** makes the wake wait again at its time. If that
  time passed, the wake runs at the next tick, as one that came due while
  the daemon was down. The wake waits again only when this call cancelled
  it. The new column `wakes.cancelled_by` holds the key of that call
  (schema 43).
- **No undo passes a bound.** At most 20 wakes wait, and at most 10 are in
  the chain since the owner last wrote. An undo of a cancel with no room
  gives `Conflict`. `formal/verus/src/wake_undo.rs` proves it.
- **The timer follows.** An undo tells the daemon to plan again, as a call
  does. The arm of a due wake stays, and its tick then asks no model (ADR
  `an-undone-wake-asks-no-model`).
- **A refusal is `Refused`.** Each mistake that the tool finds changed
  nothing, and now says so. The model reads the text and can fix the
  call. Issue #656 has the same cause in `note`, and is not fixed here.
- **A retried cancel answers the same.** It finds its own key, so it says
  `cancelled: true` again and keeps its token.

## Consequences

- With `mode = "off"`, the default, a call books and cancels as before.
- Under `enforce`, a tick books and cancels wakes with no ask, as it does
  with `off`. The bounds of ADR 0023 stay, and unattended runs stay
  read-only.
- Under `shadow`, a `wake` call no longer counts as one that `enforce`
  would stop, because it is an `Internal` tool that compensates (ADR
  `write-reversibility-in-shadow`).
- The class is `Residue`, not `Clean`. No fence keeps out a late forward
  of a call whose result the engine lost. The engine allows both classes
  for an `Internal` tool, so the owner sees no difference.
- An undo that gives `Conflict` stops the walk, so each older step keeps
  its effect. The note to the model says so.
- An older `lg` does not open a file of schema 43.
- The writes of `plan` are the next candidate. ADR
  `a-plan-write-takes-back-itself` builds it.

## Alternatives

- **A fence with a version of each wake.** It gives `Clean`, and needs a
  capture before each call and a tombstone for a booking that did not
  land. The table of the engine allows `Residue` already. Rejected.
- **A token that ends when the wake comes due.** The owner often looks at
  a card hours later. The op still waits, so the wake did not run, and an
  undo can still take it back. Rejected.
