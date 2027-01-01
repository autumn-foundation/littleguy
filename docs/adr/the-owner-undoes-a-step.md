# ADR: The owner undoes a step

## Status

Accepted, 2026-12-24, for issue #478.

## Context

The engine can undo a step while its op runs (autumn-harvest#3025). It
needs `Enforce`, a tool that compensates, and an undo source on the
worker. The notes of `lg` compensate (issue #477). The engine takes back
a memory edit only on a store that compensates, and the stores of `lg` did
not when this ADR was written (issue #658). `[reversibility]` stopped at
`shadow` (ADR `write-reversibility-in-shadow`), so no owner could ask for an
undo.

An undo can move only while a call waits. An op that ended has no run to
signal. So the approval card is the one place where an undo helps.

Issue #478 says to wait for the counts of a shadow run, or for an engine
change. The owner asked for the work now. `enforce` is opt-in and the
default stays `off`, so nothing changes for a fleet that does not ask.

## Decision

- **The mode.** `[reversibility] mode = "enforce"` starts. The harness
  gets the `Enforce` ceiling and `undo_source` over a read-only
  `sqlite::Sources` on the runtime file. Without a source, the engine
  refuses each undo with `undo_source_missing`.
- **The waivers.** The engine cannot verify the class of a tool of `lg`.
  A read therefore counts as `(internal, irreversible)`, and the table
  asks. Each read-only tool gets one `Waiver::Native` for that cell, for
  each known kind of run, with no end.
- **The steps of a card.** The card reads the history of the run that
  waits. It lists a call when it ran in this op, its undo token is open,
  its undo is not on its way, and no call after it ended its unit of work.
  `littleguy_core::undo_reach` decides this, and
  `formal/verus/src/undo_reach.rs` proves that no offered step has a point
  of no return after it.
- **The buttons.** Discord and Slack show "Undo back to here" for the
  newest steps, up to five buttons on a card. The web card lists each step.
  `lg undo <call> [--request N]` takes the id of a call or its place.
- **The order.** The engine runs a waiting call, and drains the undos after
  it. So the owner asks for the undo, then decides the call. An approval of
  a call that nobody can take back commits the unit, and the undo then
  moves nothing (`unit_committed`). The card says so, and tells the owner
  to deny that call.
- **Only the owner.** The daemon checks the uid, or the approver of the
  chat. A colleague never sends an undo (ADR
  `a-colleague-is-not-the-owner`). The `tool_undo:` prefix is reserved, so
  the daemon sends the signal through the runtime. No hook route reaches
  it. The model reads the fixed note of the engine, never who asked.
- **The note is not a message of a person.** The engine sends the note as a
  user message. `engine_note` finds it, so it shows on no page, ends no
  tick, and is not the owner's word for the reviewer (issue #657).
- **An ask is remembered.** The engine keeps a signal outside the history
  until the run reads it. The stores keep the ask, so a card does not offer
  a step twice, also after a restart. The card names the step whose undo
  is on its way. When nobody can take the waiting call back, it also says
  that an approval makes the undo come too late (issue #659).
- **An undo is no call.** `lg lately` names the calls of a tick, and an undo
  of the owner adds none.
- **Unknown outcomes.** A call that failed after it went out holds the next
  call of its tool. Its card asks what happened: it ran, or it did not run.
  After more unknown calls than the engine keeps, only a clear of the hold
  is left. `lg reconcile <id> <ran|not-run|clear>` does the same.
  The owner then decides the waiting call. The answer holds across messages,
  even if this op never calls the tool again (#710). After `not-run` or
  `clear`, the engine still requires one approval of the tool once it
  processes the answer. A denial rejects only that call. Later calls keep
  asking for approval, not for the outcome (#839). The reviewer of `approve =
  "auto"` skips such a call and each point of no return.
- **Two writes of one note.** Each undo of a note raises its version. So
  the undo of an older write saw another version, and gave `Conflict`. An
  undo back to before two writes stopped at the first text. The store now
  keeps the version before each guarded write (`note_priors.before`, schema
  39). A version that an undo left counts as the version whose text it
  brought back. A write by anyone else still gives `Conflict`.
- **Undo connects.** An undo that needs a grant waits on
  `undo_authorization`. It joins `lg approvals` and the cards.
- **Demotions.** A tool that breaks its class is demoted. `lg reversibility
  clear <tool>` and the Reversibility page clear it. The clear names the
  count that the owner saw, so a later violation keeps the tool demoted.

## Consequences

- `Enforce` only adds asks. The approval gate stays, and unattended runs
  stay read-only by default.
- The engine counts a read of an app tool as a point of no return. After
  the first one in a unit, the next read asks, and no waiver lowers that
  ask. A tick that writes a note and reads once asks nothing. A second read
  waits for the owner. autumn-harvest#3191 asks for the fix. `lg` does not
  work around the rule. Until then, `enforce` asks often.
- `update_plan` is the one read with an undo. The plan block asks for the
  call after each step, so as a plain read it ended the undo of the steps
  before it (issue #659). It changes nothing outside the op, so its undo has
  nothing to put back, and no card lists it as a step. The plan text stays
  in the conversation after an undo. The model updates it, as the note of
  the engine tells it to read the state again.
- A write that no undo takes back is also `(internal, irreversible)`, and
  only reads have a waiver. So a write of a file asks, in a chat and on a
  tick. More tools that compensate lower this load. `plan` compensates
  since ADR `a-plan-write-takes-back-itself`.
- An undo back to a step also takes back each later step. A memory edit is
  such a step since ADR `a-memory-edit-takes-back-its-own-write`. Before
  it, each memory edit asked, and an approval of one ended the undo of the
  steps before it.
- The engine decides at the end. A card can offer a step that the engine
  refuses, because a note changed since, and the note to the model says so.
- `reversibility` stays a restart section, and the downgrade risk of issue
  #475 applies: drain the runs before a return to an older release.
- The editor bridge shows only approve and deny.
- `write_file` and `delete_file` compensate since ADR
  `a-file-write-takes-back-itself`, so a file write no longer asks by its
  class.
