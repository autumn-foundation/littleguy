# ADR: A plan write takes back itself

## Status

Proposed, 2026-12-25, by the Nova persona run. It waits for Mark. It
builds the next candidate of ADR `a-booked-wake-takes-back-its-own-write`.

## Context

Under `[reversibility] mode = "enforce"`, the engine asks before each
write that no undo takes back. ADR `the-owner-undoes-a-step` names the
writes of `plan` as such a load. `plan` read as `(internal,
irreversible)`. This had three effects:

- Each idea, each research note and each progress note asked the owner,
  in a chat and on a tick. The heartbeat and the reflection exist to write
  these.
- An approval of one ended the undo of every step before it.
- A mistake of the model, such as a missing `body`, gave an error of kind
  `Tool`. The engine reads that kind as an unknown outcome, and holds the
  next `plan` call until the owner says what happened.

Ideas, goals and their notes are rows in `memory.db`, and littleguy
controls each write to them.

## Decision

- **`plan` compensates.** It becomes a struct tool in `plan_tool.rs`, in
  feature `plans`. It declares `Residue` and `compensates()`. Its name,
  effect, input and answers stay as they were. No config.
- **The token.** Its target is `idea:<id>` or `goal:<id>`. A call that
  filed an item has `Inverse::Discard`, and a call that wrote a note has
  `Inverse::Native`. No text of the call goes into the token.
- **The undo of `add_idea` and `propose_goal`** withdraws the item: the
  idea is dropped, or the goal is declined. The row stays, so a late try of
  the call finds it and files nothing. An idea with a note, or with a goal
  that waits, gives `Conflict`. So does an item that the owner decided.
- **The undo of a note** removes the note. When that note concluded the
  idea or finished the goal, the item is open or active again. An ended
  item takes no note, so the note that ended it is its newest one. No new
  column has to say so.
- **The check goes back too.** A progress note moves the next check of its
  goal. The new column `goal_notes.before_ms` holds the check before the
  note (schema 45). The undo restores it, unless a later note moved it. A
  check whose time passed since is due at once.
- **No undo passes a bound.** At most 100 ideas are open and 50 goals are
  active. An undo with no room gives `Conflict`.
- **A refusal is `Refused`.** Each mistake that the tool finds changed
  nothing, and now says so, as in `wake`.

`formal/verus/src/plan_undo.rs` proves that an undo withdraws only an item
that waits and that nothing names, and that an item that comes back stays
inside its bound.

## Consequences

- With `mode = "off"`, the default, a call does what it did before.
- Under `enforce`, a tick changes ideas and goals with no ask, as it does
  with `off`. A proposed goal still does nothing until the owner accepts
  it. The bounds of the store stay, and unattended runs stay read-only.
- Under `shadow`, a `plan` call no longer counts as one that `enforce`
  would stop.
- A note that an undo removed is gone. The other notes of the store stay
  for good, as before.
- The owner cannot tell an idea that they dropped from one that an undo
  withdrew. Neither shows in a listing.
- The class is `Residue`, not `Clean`: no fence keeps out a late forward
  of a call whose result the engine lost. After an undo of a note, such a
  forward would write the note again.
- An undo that gives `Conflict` stops the walk, so each older step keeps
  its effect. The note to the model says so.
- An older `lg` does not open a file of schema 45. The memory undo of
  issue #658 takes schema 44.

## Alternatives

- **Delete the item.** A late forward of the call would then file it
  again, and an id that the model saw would name nothing. Rejected.
- **A status `withdrawn`.** It tells the undo apart from a drop of the
  owner. No listing would show the difference, and each reader of the
  status would need one more case. Rejected for now.
- **Only the notes.** An op often files an idea and then researches it, so
  its undo would stop at the first step. Rejected.
