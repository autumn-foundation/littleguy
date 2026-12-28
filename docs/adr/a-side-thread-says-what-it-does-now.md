# ADR: A side thread says what it does now

## Status

Accepted, 2026-12-28. It joins two decisions: ADR
`a-littleguy-has-side-threads` and ADR `the-chat-says-what-it-does`.

## Context

The owner gives jobs to side threads and does something else. The list of
the threads then shows one word for each: "working". A thread that runs its
tests for ten minutes looks the same as one that hangs. The README says that
`lg threads` prints "each thread and what it does now", but it prints the
phase only.

The chat has a better answer since ADR `the-chat-says-what-it-does`: a line
such as `Running cargo test`. That line needs an open stream. The list has
none, and neither has a page that opens in the middle of a turn.

## Decision

- **The daemon remembers the calls that run.** The wrapper that sends each
  tool call to an open chat also notes it in the live taps of its
  conversation, watched or not. The note goes when the call ends, or when
  the engine drops it. Nothing goes to the disk.
- **The newest call that runs shows.** A turn can run several calls at one
  time. The line is the one that started last. When it ends, an earlier call
  that still runs shows again. The kernel is `littleguy-core::steps`.
- **One line in three places.** The thread list of the page, `lg threads`
  and the `read_thread` tool of the main chat show the line. From the first
  minute on, they also show for how long: `Running cargo test (4m)`. So the
  owner can ask in the main chat what a thread does.
- **A page joins a turn that runs.** The page of a thread already asks every
  two seconds whether its turn ended. The answer now brings a new call as
  well, and the status under the thread shows it as a step. It answers with
  no content while nothing changed.
- **A thread that thinks shows only "working".** A model call is no step.
- **A list never waits for a thread.** It takes the note only when the place
  of the thread is free. That place is taken only while the daemon of the
  thread opens or closes, and no tool runs then.
- **Only `read_thread` tells the model.** The line comes from the arguments
  of a call, which can hold text from outside. That tool marks its result as
  such text already. The `threads` tool does not, so it says nothing new.
- **`run_code` counts.** The guard adds `run_code` after the other tools get
  their wrappers. So no chat showed it, no tick log named it (issue #761),
  and Stop in an editor did not end it (issue #760). The guard now gives it
  the same wrappers. It is the call that takes the longest, so a list
  without it would be of little use.

The feature is `thread-steps`, on by default. It needs `subthreads`. A build
without it says only "working", as before.

## Options

- **Keep the line in the store.** Each call would write two rows, and a
  restart would leave a line of a call that no longer runs.
- **Open a stream for each thread of the list.** The page would hold one
  connection for each thread, and the command line and the main chat would
  still know nothing.

## Consequences

- `SubthreadEntry` has a new field `step`, with the line, the start and the
  number of the call. Two calls can start in one millisecond, so a page tells
  them apart by the number too. It is
  left out when there is none, so an older client reads the list as before.
  The chat of zerg can show it too.
- The list of the page asks every ten seconds. A call that is shorter often
  never shows there.
- The main chat has no such line outside its own stream yet.
- The line is a preview. The tick log and the history keep the record.

There is no Verus proof. The kernel keeps a list and shows its last entry.
A property test covers each order of starts and ends.
