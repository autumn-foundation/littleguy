# ADR: A side thread goes on after a connect

## Status

Accepted, 2026-12-29. It joins two decisions: ADR
`a-littleguy-has-side-threads` and ADR `a-call-waits-for-a-connect`. It
changes one consequence of the first: "A call of a thread that waits for a
connect goes on when the owner decides it, not when the account connects".

## Context

A call that needs an account with no connection waits. In the main chat it
goes on a second after the owner connects the account. The text of the wait
says so everywhere: "Run `lg connect acme`, and the call goes on by itself".

A side thread shows the same text, but there it is not true. The daemon of a
thread that waits closes, so nothing looks for the account. The owner
connects it, and the job stands still until its deadline denies the call. No
text names the way out, `lg approve`, because the text of a connect says
that the owner does not need it.

## Decision

- **The host looks for the account.** It keeps which account each thread
  waits for. At each tick it asks the store of the connections for each such
  account, once, however many threads wait for it. The daemon of a thread
  opens only when its account is there. With no such thread, the look reads
  nothing.
- **The thread looks again and answers.** It checks its own request and the
  account before it answers `Connected`. So a look that is late changes
  nothing: a request that is over, or one that waits for an approval, stays
  as it is. The kernel `subthread::goes_on` says when a call goes on, and
  Verus proves that it never does so in a turn that must end.
- **Beside the main chat.** The look runs beside the main loop, so a long
  turn of the main chat holds up no thread. It has a clock of its own beside
  that of the deadlines, because a remote San Mateo can take five seconds to
  answer.
- **A restart forgets nothing.** The host drives each thread that waits at a
  start, and learns its account from the request. An account that the owner
  connected meanwhile counts then.
- **The answer goes where it belongs**, as after a press (ADR
  `a-side-thread-asks-in-the-chat`). The answer of a turn that the owner
  asked for goes to the approver, with the name of the thread before it. A
  turn that the main chat asked for gives its report.

The feature is `thread-connects`, on by default. It needs `subthreads` and
`oauth`. A build without it waits for `lg approve`, as before.

## Options

- **Keep the daemon of each thread that waits open.** It would look at its
  own wait as the main chat does. That costs an open runtime file and its
  memory for as long as an hour, for each thread.
- **A call from the connect page.** The page of the local San Mateo could
  tell the host. A remote San Mateo and an import could not, and the main
  chat already has the look.

## Consequences

- One connect moves each thread that waits for that account, and the main
  chat.
- With a remote San Mateo, each account that a thread waits for costs one
  request a second while it waits, as a wait of the main chat does.
- The notice of a thread still has no connect link in it. It names
  `lg connect`.
- "Connected" and `lg approve` still answer at once.
- The main loop makes the link of `lg connect`. So the command itself still
  waits for a long turn of the main chat, but the thread does not wait after
  the connect.
- `lg approvals` names `lg threads show` for a request of a thread, because
  `lg history` reads the main chat only.
