# ADR: A littleguy has side threads

## Status

Accepted, 2026-12-26. Mark asked for it and approved the design. This
record covers step 1 of four. The later steps have their own section below.

## Context

An assistant had one conversation. A question about one subject waited for a
long turn about another, and both filled one context window. The owner wants
more conversations with the same assistant: the same memory, the same config
and the same skills, with a chat of their own. They must cost nothing while
no one talks to them, and there must be no second daemon.

The engine drives one run at a time on one runtime file. So a second
conversation in the same file waits for the first one, whatever `lg` does.

## Decision

- **A thread is a run, not a process.** A side thread is an agent run
  inside `lg serve`. A message opens its runtime file, the turn runs, and the
  file closes. Between two turns a thread is rows on disk.
- **One runtime file a thread.** The files are in `threads/` beside the
  database of the owner. So the threads and the main chat run at the same
  time, with no change to the engine.
- **The same agent.** Each file holds a run of the same agent id. The scope of
  the memory is that id, so each conversation reads and writes one memory.
  The config, the skills and the tools are those of the main chat.
- **A clean chat with a copy of the files.** A new thread starts with no
  turns and with a copy of the workspace of the main chat. It reads the main
  chat with the tool `read_main_chat`, whose result is marked as untrusted
  text.
- **Each mark belongs to one conversation.** The approval that waits, the
  mark of outside text, the usage and the attended mark are state of one
  daemon object, and each thread has its own. An approval is stored with the
  seat that asked. A wait stops only its own thread. A request number is
  unique over all threads, so `lg approve 7` reaches the right one.
- **A kernel decides the phases.** `littleguy-core::subthread` holds the
  phases (idle, working, waiting, archived), which seat may decide a request,
  and which seat holds a project. `formal/verus/src/subthread.rs` proves
  that an archived thread never runs, that a thread that waits is never
  archived, and that no seat decides the request of another one.
- **One conversation writes a project at a time.** The first write of a turn
  takes the project. Another conversation gets an error that names the holder.
  The end of the turn lets go.
- **The main chat keeps the duties.** Heartbeats, wakes, briefs, follow-ups,
  chat services and the news belong to the main chat. A wake that a thread
  books fires in the main chat.
- **No count limit.** A thread that rests costs a file. The owner archives a
  thread to take it off the list, and can restore it. Its turns stay readable.
- **The thread files ship.** With `[durability]`, each file ships under the
  replica of its owner while it is open, and the close ships the rest. A host
  with an empty volume gets it back at the first use.
- **One door.** `in_subthread` wraps a request of the socket or the owner
  hook. A thread takes messages, decisions and reads. Anything else goes to
  the main chat. The web page and `lg chat --thread` use the same door.

### The later steps

2. The main chat opens, messages, reads and stops threads. They report to it,
   and their files merge back.
3. zerg shows the threads, and passes the messages through.
4. Each thread gets a git worktree of a project.

## Consequences

- The feature `subthreads` is on by default. A build without it has one
  conversation, and the requests answer that it is off.
- **Memory.** Eight threads in a turn at once added 47 MB to one `lg serve`,
  so about 6 MB for each. The allocator keeps part of it after the turns. One
  thread that ran 360 turns held the process at 90 to 100 MB of its own pages
  from the 80th turn on. The main chat alone held 60 MB after 60 turns. This
  is a debug build on one machine, with a stub model.
- The files of a thread do not go back to the main chat until step 2.
- Two conversations can write the memory at once. The store keeps one writer,
  so a write waits for the other one, as it does for a reflection.
- **`run_code` with a project is not held.** The hold is on the project tools
  that write. A script that writes a project by `run_code` can still meet
  another conversation. Step 4 ends this.
- A background job that a thread starts wakes the main chat at its end.
- An approver on Slack or Discord gets no notice of a request of a thread.
  The pages, `lg approvals` and the zerg inbox show it.
- A call of a thread that waits for a connect goes on when the owner decides
  it, not when the account connects.
- The diary, the history and the rhythm read the main chat only. The spend
  counts the threads.
- The workspace folder of a thread does not ship to the replica, as that of
  the main chat does not. A thread on a new disk starts its next turn with
  an empty workspace, and the main chat gets a wake that names the thread
  (ADR `a-lost-workspace-starts-empty`).
