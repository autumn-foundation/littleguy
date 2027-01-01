# ADR: The main chat writes to the threads of the owner

## Status

Accepted, 2026-12-31. It changes one rule of ADR
`a-littleguy-has-side-threads`: "The owner's threads stay with the owner."

## Context

In zerg, one session host runs the coding sessions of an owner. Each session
is a side thread that the owner opened. Mark wrote to the host: "You can let
all the open littleguy threads know that main was fixed and to pull it". The
host could list and read the threads, but `threads` refused each message to a
thread of the owner. Mark then had to open each session and type the same
words. He wants the host "to work as a coordinator for all the coding
sessions".

The old rule kept words that the owner did not write out of the owner's
threads. It also stopped the words that the owner asked for.

## Decision

- **A watched turn may write.** The main chat sends a message to a thread of
  the owner only in a turn that a person watches. A heartbeat or a wake
  may not. The kernel `may_write` says so, and Verus proves it.
- **A colleague may not.** While the main chat holds a message of a colleague,
  it writes to no thread of the owner. The mark would stay on the thread, and
  each later write there would wait for the owner.
- **The thread shows who wrote.** The message starts with "The main chat
  passes this on for the owner:". So the owner and the model both see that
  these are not the owner's own words.
- **The marks still travel.** A main chat that read outside text brings that
  mark, as with its own threads.
- **`threads` lists.** The action `list` gives the number, the name, the
  state, the project and the opener of each open thread. `read_thread` lists
  them too, but it also gives the text of the running call, so it marks the
  main chat. The way to pass a message on needs no mark.
- **No report.** The turn answers in the chat of the thread, where the owner
  reads it. A report wakes the main chat, and a message to ten sessions
  would cost ten more turns.
- **Stop and archive stay with the owner.** The main chat never ends the work
  of a thread that it did not open.

## Consequences

- One request reaches each open session of a repository. The main chat makes
  one call for each thread.
- A thread that works takes the message when its turn ends. A thread that
  waits for the owner takes it after the decision.
- The model picks the threads and the words. A wrong pick costs a turn of
  that thread, and the owner sees the message there.
- The same message to one thread within an hour is refused, as before.
