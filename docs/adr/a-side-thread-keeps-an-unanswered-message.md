# ADR: A side thread keeps an unanswered message

## Status

Accepted, 2027-01-01. It extends two decisions: ADR
`a-littleguy-has-side-threads` and ADR
`the-main-chat-writes-to-the-threads-of-the-owner`.

## Context

The main chat passes one message of the owner on to each coding thread. When
the model provider refuses the turn of a thread, the message is gone (issue
875). The turn of a failed op is not in the transcript, so the page of the
thread shows neither the message nor the error. The thread has no report for
the main chat, because the owner reads the answer in the thread.

Since issue 762, `lg threads` says "last turn failed". It does not say which
message was lost, and the next turn that works takes the mark away. To send
the message again by hand, the owner must remember it. The main chat could not
help: it refused the same message to one thread for an hour.

A failure of the provider seldom hits one thread only. With ten threads, the
owner has ten messages to look for.

## Decision

- **The message stays where it waited.** Each message of the main chat and each
  wake of `lg` is a row on disk before its turn. The end of the turn now notes
  that the turn gave no answer, and why, in the same transaction as the phase
  of the thread. A restart loses nothing.
- **The owner sees it in the thread.** The page shows the message and its error
  under the turns, and `lg threads show` prints them. `lg threads` counts them,
  and the list beside the chat says "no answer".
- **The owner sends it again, or dismisses it.** The page has a button for each.
  `lg threads resend 3` sends each such message of one thread, and `lg threads
  resend` those of each open thread. `lg threads dismiss 3` lets them go.
- **A message goes out again once.** The new send is a new row with a new key,
  because the engine runs a key only once. The old row ends there, so a second
  press sends nothing. The kernel `thread_message::step` says so, and Verus
  proves it. When the new turn fails too, the new row stays for the owner.
- **A new send gets no more rights.** The row keeps whether a person watched
  the run that wrote it. The thread keeps its marks of outside text.
- **The main chat may send it again while the owner watches.** The same message
  counts as no loop then, and it takes the place of the old one. In a turn that
  nobody watches it is still a loop, so a provider that is down makes no chain
  of sends and reports. The kernel `thread_message::repeats` says so.
- **The main chat learns the number only.** `threads` with `list` gives the
  count, so the main chat can tell the owner which threads have no word yet.
  The error can hold text of the provider. Only `read_thread` shows an error,
  and it marks its result as outside text.

The feature is `thread-resend`, on by default. It needs `subthreads`. A build
without it says only that the last turn failed.

## Options

- **Try again automatically.** The engine already tries a transient error four
  times. After that the cause is often an empty account or a bad key, and each
  new try costs money or fails again. The owner knows when it is fixed.
- **A report to the main chat.** ADR
  `the-main-chat-writes-to-the-threads-of-the-owner` left it out, because a
  message to ten threads would cost ten more turns. The main chat is often on
  the same provider, so its turn would fail too.
- **Put the message in the transcript.** The engine owns the transcript, and it
  commits a turn as a whole.

## Consequences

- `SubthreadEntry` has two new fields, `queued` and `unanswered`. They are left
  out at zero, so an older client reads the list as before. zerg can show them.
- Schema 59 adds the key of the last turn to a thread, and the error to a
  message. A message that got lost before the upgrade does not come back.
- A message that the owner types in a thread shows its error at once, as
  before. It is not a row of the queue, so it does not stay.
- An archived thread keeps its messages with no answer. It takes them again
  after a restore.
