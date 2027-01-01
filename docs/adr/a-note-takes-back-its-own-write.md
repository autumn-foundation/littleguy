# ADR: A note takes back its own write

## Status

Proposed, 2026-12-20, by the Nova persona run, for issue #476. It waits
for Mark.

## Context

Under `Enforce`, the engine can undo a step while its op runs (ADR
`write-reversibility-in-shadow`). It undoes a call only through the tool
that made it: the tool declares `compensates()`, returns an undo token
from `execute_effect`, and takes the effect back in `compensate`. No tool
of `lg` did that. So every write read as irreversible, and the shadow
counts showed that `Enforce` would stop each `note` call.

`note` is the smallest case. It writes littleguy's own SQLite file, so
littleguy controls every write to it. It was an `FnTool`, which cannot
compensate, and its rows had no version.

## Decision

- **A struct tool.** `note` becomes `NoteTool`, in feature `notes`. Its
  name, input, output and `Internal` effect stay as they were. It
  declares `Clean`, `captures()`, `compensates()` and the `VersionCas`
  fence. No config.
- **A version that never comes back.** The table `note_marks` holds the
  write counter of each name. Each write and each delete raises it, also
  through `write_note` and `delete_note`. A delete keeps the row. So a
  delete and a new write of the same name never bring back an old
  version, and a guard on an old version never holds again. The issue
  proposed a `version` column on `notes`. That column goes with the row
  on a delete, so the counter lives in its own table.
- **The prior by key.** The table `note_priors` keeps the text before
  each guarded write, under the forward key of the call, with the end of
  its undo window. A token then holds refs only: `{"before": v0}`, the
  target `note:<name>` and the version after. The note text stays out of
  the token. Each guarded write drops the priors whose window closed. The
  window is `ToolContext::undo_deadline`, or
  `reversibility::DEFAULT_UNDO_WINDOW` (24 hours).
- **The capture.** `classify` reads the version and returns `Clean`
  with `IfMatch { version }` and `VersionCas`, for each call. A capture
  that read as irreversible would demote the tool, which declares `Clean`
  (issue #656). A name too long for a target (512 bytes) goes by its
  digest, `note-sha256:<hex>`, and the inverse then holds the name too.
- **A refusal.** A call that breaks a rule, such as one with no name,
  changed nothing. So it ends as `Refused`, and the model reads why. Any
  other kind reads as an unknown outcome, and holds the next `note` call.
- **The forward.** `execute_effect` checks the version and writes in one
  `IMMEDIATE` transaction. At another version it writes nothing and
  returns a `Refused` error that tells the model to read the note again.
  It echoes the precondition and returns the token, with
  `with_idempotent_inverse`. A call with no precondition, as in an op
  that does not opt in, writes as before and keeps no token.
- **The undo.** `compensate` reads the version now and picks a step with
  `littleguy_core::note_undo::step`. The kernel follows the `VersionCas`
  row of `plan_fence`, with one branch first: a second undo of the same
  write, with no write since, gives `AlreadyRestored`. At the version
  after the write, it restores the prior under that version, and deletes
  a note that was absent before. At the version before, it raises the
  version under that version, and gives `Fenced`. Else it gives
  `Conflict` and writes nothing. A restore also goes to the AletheiaDB
  mirror, as a write does. A prior past its window gives `Expired`.
  ADR `the-owner-undoes-a-step` adds the undo of two writes of one note.
- **The fence case.** `fence_case` builds the tool over a fresh memory
  store with one note, and another writer that can cut into the next
  guarded write, inside its transaction and before its check.
  `conformance::check(&NoteTool)` runs the five race scenarios of the
  engine in a test.
- **A move copies neither table.** A prior only serves an undo in the op
  that made it, and a move runs before any op. A moved note starts again
  at version 0.

## Consequences

- Nothing changes for the owner until `Enforce`, which `lg` refused until
  ADR `the-owner-undoes-a-step`. A shadow run keeps no undo registry.
- Under `shadow`, a `note` call does not count as a call that `Enforce`
  would stop. The engine alone would count it: a shadow run holds no undo
  token, so it keeps the class clamp and reads the call as `(internal,
  irreversible)`. So under `shadow` the profile waives that cell for each
  `Internal` tool that compensates, and for each read, as `Enforce` does
  (issues #555 and #556). A waiver changes no decision in shadow.
- One limit stays. No waiver lowers the pivot rule, and in a shadow run a
  `note` write still ends its unit. So a later call of the same op can
  count as a pivot ask that `Enforce` would not make. Only the engine can
  fix that.
- A tick may write a note (ADR 0029). Under `Enforce` the table allows
  `(internal, clean)`, so a tick keeps its note writes. Nobody undoes a
  tick, because its op ends before anyone can ask.
- A live undo reaches a note write only while its unit is open. Any
  call of a tool that does not compensate is a pivot, also a read: an app
  tool cannot be `Confined`, so its class clamps to irreversible. An undo
  after such a call gives `unit_committed`, and the note stays. The test
  `an_undo_in_a_live_run_puts_the_note_back_before_the_next_turn` waits on
  a compensable pause for that reason. Issue #478 meets this first.
- `note_marks` keeps a row for each name ever written, deleted ones too.
  A row is a name and a number, and the store bounds no note count
  either (ADR 0034).
- `formal/verus/src/note_undo.rs` proves the step and its guard: each
  step that writes is guarded by the version that the undo read.
- Later candidates on the same store: `wake` (book and cancel) and the
  writes of `plan`. `mail_draft` and `calendar_create` are issue #477, and
  an undo from an approval is issue #478.
