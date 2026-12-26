# ADR: A file write takes back itself

## Status

Proposed, 2026-12-26, by the Nova persona run. It waits for Mark. It is
the next step after the undo of notes, drafts, wakes and memory edits.

## Context

Under `[reversibility] mode = "enforce"`, the owner takes back a step of a
live op from the approval card of a later call (ADR
`the-owner-undoes-a-step`). `write_file` and `delete_file` declared no
undo. So each of them read as a write that nobody can take back. Two
things followed:

- Each file write and each delete asked the owner.
- An approval of one ended the undo of each step before it.

That ADR names a file write as a call that still asks. The first shadow
test counted one stop for one `write_file` (ADR
`write-reversibility-in-shadow`).

The files are the easiest case. The workspace is a chain of whole
snapshots, and the state of the assistant names the head. The engine
already undoes a call that moved the head: it moves the head back. It does
this only while the unit of the call is open, and a call keeps its unit
open only when its tool compensates.

## Decision

- **Both tools compensate.** `write_file` and `delete_file` become one
  type, `FileChange`. Their names, inputs, answers and `Write` effect
  stay as they were. They declare `Clean` and `compensates()`.
- **The engine does the undo.** The token holds `Inverse::Discard` and the
  target `file:<path>`, with no text of the file. `compensate` does
  nothing and agrees. The engine then moves the head to the snapshot
  before the call. An undo of many calls moves the head once.
- **`Clean`, with no fence.** A call changes nothing but the workspace.
  Only a recorded result moves the head, so no late write lands after the
  undo. The engine asks for a fence only on a target outside the
  workspace.
- **A token for each call that ends well.** A write of the same text and a
  delete of no file get one too. A call with none would end the undo of
  the steps before it.
- **A failed call is a refusal.** The engine saves the workspace only after
  a call that succeeds. So a bad path or a missing `text` changed nothing,
  and its error is `ErrorKind::Refused`. Before, `enforce` read it as an
  unknown outcome and held the next call of the tool. The model reads the
  same text.
- **`shadow` counts what `enforce` does.** A shadow run holds no undo
  token, so the engine counts an ask for the (write, irreversible) cell.
  The profile waives that cell for a `Write` tool that is `Clean` and
  compensates, as it does for `note`.
- **No kernel of our own.** This change decides nothing. The rule for the
  order of the head moves is in the engine, with its proof there. So there
  is no new Verus module.

## Consequences

- With `mode = "off"`, the default, nothing changes.
- Under `enforce`, a file write in a chat no longer asks by its class, and
  the card of a later call offers its undo.
- Under `enforce`, a tick writes its files with no ask, as it does under
  `off`. It still needs the permission of the owner (ADR
  `a-tick-writes-its-workspace`). Without it, the engine refuses the
  write. An op of a tick that ended has no undo.
- **A write after a read still asks.** The engine counts a read of a tool
  of `lg` as a point of no return, and `read_file` is one. So an op that
  reads a file and then writes it asks once for that write, and the undo
  reaches back to the read only. This is the known limit of
  autumn-harvest#3191, and it holds for `note` too.
- `shadow` still counts a pivot ask for a later call of the same op. In a
  shadow run the engine keeps each write as a point of no return, as ADR
  `a-note-takes-back-its-own-write` says for `note`.
- An undo takes back whole snapshots, from the newest call on. The
  undo of an older write takes each newer one back too, as for each other
  step.
- `run_code` with shared files, and `start_job`, also use the workspace.
  They can act outside it, so they stay irreversible.
