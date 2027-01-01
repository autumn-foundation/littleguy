# ADR: A side thread asks in the chat

## Status

Accepted, 2026-12-27. It changes one consequence of ADR
`a-littleguy-has-side-threads`: "An approver on Slack or Discord gets no
notice of a request of a thread".

## Context

A side thread works while the owner is elsewhere. When a call of it waits
for approval, only the pages, `lg approvals` and the inbox of zerg show it.
The approver on Discord or Slack hears of each request of the main chat, but
not of this one. So the job stands still until its deadline denies the call,
and the owner learns of it afterwards.

## Decision

- **A thread asks the same person in the same chat.** The daemon of a thread
  uses the chat clients and the `approver` of the main chat. The notice is
  the one of the main chat, with the number and the name of the thread before
  it. Nobody new can decide anything.
- **A press goes to its thread, beside the main chat.** The queue of the
  main loop looks up which conversation asked. It hands the press to the
  loop of that thread, so a long turn of the main chat never holds it up.
  Discord takes an answer within three seconds. So each bot takes its presses
  off the event stream before the loop that runs the messages.
- **The approver of now decides.** A thread that waits keeps the config that
  it asked under. The approver is the exception: the main chat and its
  threads share one value, read at each press and each notice. A reload in
  the middle of a turn counts too. So a person who is no longer the approver
  sees no new request and decides nothing.
- **An old button opens nothing.** A press on a request that is decided or
  closed gets its answer from the store. The daemon of the thread stays shut.
- **A lost notice goes out again.** A thread at rest has no loop that would
  try again. So the host keeps the time of the next try, and drives the
  thread then. It does so beside the main loop, which also ends a wait at its
  deadline while the main chat works. The waits come from the kernel `answer_retry`: 5 seconds to 10
  minutes, and an end after 16 sends. Its new function `failed_after` counts
  a send only when it was due, because one drive can send twice.
- **The answer goes where it belongs.** After a press, the answer of a turn
  that the owner asked for goes to the approver, with the thread before it.
  A turn that the main chat asked for gives no answer there: its report goes
  to the main chat, which tells the owner what matters.
- **The name of a thread is shown as code.** It can come from a message that
  holds text from outside. Shown as code, it makes no link and calls no one.
- **The relay waits for the thread.** The hook of a press through zerg stays
  open until the turn of the thread rests, as it does for the main chat. So
  the Sprite stays awake, and the status in the answer holds the new wakes.

The feature is `thread-notices`, on by default. It needs `subthreads`. A
build without it asks only on the pages and the command line, as before.

## Options

- **A list of the waiting threads in the main chat.** The main chat would
  tell the owner in its next answer. That costs a model call, and it waits
  for the owner to write.
- **The main daemon sends the notice.** It would need the record, the undo
  steps and the decision of another runtime file. The daemon of the thread
  has them all.

## Consequences

- An owner with an `approver` gets more direct messages: one for each request
  of a thread. `approve = "auto"` lowers the count, as in the main chat.
- A connect request of a thread names `lg connect` and has no link in it.
  The thread goes on by itself after the connect (ADR
  `a-side-thread-goes-on-after-a-connect`).
- A decision on the command line or a page leaves the buttons of the notice
  in the chat, as in the main chat. A late press says that it is decided.

## Follow-up: changing approvers (#762)

A notice counts once per request and recipient. When the approver changes,
the new approver gets buttons for requests that still wait, including those
of the main chat. Returning to a previous approver does not send a second
copy. The press still checks the current approver. Older sent records have
no recipient, so a pending request can give one extra notice on upgrade.
