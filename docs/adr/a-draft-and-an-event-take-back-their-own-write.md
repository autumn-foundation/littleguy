# ADR: A draft and an event take back their own write

## Status

Proposed, 2026-12-21, by the Nova persona run, for issue #477. It waits
for Mark. It changes the row of `calendar_create` in ADR 0010.

## Context

`note` is the first tool of `lg` that compensates (ADR
`a-note-takes-back-its-own-write`). Its store is littleguy's own SQLite
file. The next writes that an owner may want back are at Google: a draft
in Gmail and an event in the owner's calendar. Both make one new thing,
so a delete takes each back. Both read as irreversible today, so the
shadow counts show that `Enforce` would stop each one.

An event with attendees is different. Google mails each attendee an
invite when it is made, and no delete takes that mail back. One tool
cannot declare an undo for some calls and an outside effect for others,
because the engine reads the class of a tool, not of a call.

## Decision

- **`mail_draft` compensates.** It declares `Residue` and
  `compensates()`. `execute_effect` saves the draft and returns a token
  with `Inverse::Discard`, the target `gmail:draft:<id>` and the message
  id of the draft as its post version. Gmail gives an edited draft a new
  message id, so the id is the version of the draft.
- **`calendar_create` compensates, and invites nobody.** It declares
  `Residue` and `compensates()`, and refuses `attendees` with a message
  that names `calendar_invite`. Its token holds `gcal:event:<id>` and the
  etag of the event.
- **`calendar_invite` sends invites.** It makes an event with one
  attendee or more, with `sendUpdates=all`. Its effect is `External`, it
  declares no compensation, and it always waits for the owner, as an
  invite of `calendar_create` did. The approval card shows it as before.
- **The undo reads, then deletes.** `compensate` reads the target. A 404
  or a 410, or a cancelled event, gives `AlreadyRestored`. Another
  version gives `Conflict`, and nothing is deleted. Else it deletes the
  target, an event with `sendUpdates=none`, and gives `Restored`. A
  delete that finds the target gone gives `AlreadyRestored`. The kernel
  `littleguy_core::discard_undo` sorts each status and picks the step,
  and `formal/verus/src/discard_undo.rs` proves that the undo deletes
  exactly a live target at the version that the write left.
- **An account that is gone asks for one.** A call with no connected
  account, or a 401, gives `NeedsAuthorization`. The engine then parks an
  attended undo on `undo_authorization_name` and sends one notice. Any
  other failed answer is an error, and the undo stops.
- **A refusal.** A call that breaks a rule, a failed read of the mail that
  a draft answers, and a 4xx of Google changed nothing. So each ends as
  `Refused` (issue #656). A 408, a 5xx or a lost answer can follow a call
  that ran, so it stays an unknown outcome. `mail_send` and
  `calendar_invite` follow the same rule.
- **No fence and no capture.** Neither API offers an atomic version
  check on a delete that this tool can prove. A change of the owner
  between the read and the delete is lost. So the class stays `Residue`,
  never `Clean`. No config.
- **A token only when Google names what it made.** An answer with no id
  or no version keeps no token, and so does an id with a character that
  could leave its path. The call still lands.

## Consequences

- Nothing changes for the owner until `Enforce`, which `lg` still
  refuses. A shadow run keeps no undo registry. Under `shadow`, a draft
  and an event now read as `(write, residue)`.
- Under `Enforce`, the table asks for `(write, residue)` and the attended
  modifier lowers it. So an attended draft runs as today, and an
  unattended one asks. Unattended runs stay read-only either way.
- The model sees a new tool and a narrower `calendar_create`. A skill or
  a guide that puts attendees on `calendar_create` now gets a refusal
  that names `calendar_invite`.
- A draft that the owner sends before the undo is gone from the drafts.
  The undo then gives `AlreadyRestored`, and the mail stays sent.
- Reconcile by key stays out: an event id allows base32hex only, so it
  cannot hold a forward key with a hyphen.
- Issue #478 lets the owner undo a step from an approval card. These
  tokens are its first remote ones.
