# ADR: A littleguy has side threads

## Status

Accepted, 2026-12-26. Mark asked for it and approved the design. This
record covers steps 1, 2 and 4 of four. Step 3 is in zerg.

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
  file closes. After a message of the owner it closes two minutes later (ADR
  `a-thread-stays-open-for-the-next-message`). A thread that rests is rows on
  disk.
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
  which seat holds a project Sprite, and which push may replace a branch. `formal/verus/src/subthread.rs` proves
  that an archived thread never runs, that a thread that waits is never
  archived, and that no seat decides the request of another one.
- **The main chat keeps the duties.** Heartbeats, wakes, briefs, follow-ups,
  chat services and the news belong to the main chat. A wake that a thread
  books fires in the main chat.
- **No count limit.** A thread that rests costs a file. The owner archives a
  thread to take it off the list, and can restore it. Its turns stay readable.
- **The thread files ship.** With `[durability]`, each file ships under the
  replica of its owner while it is open, and the close ships the rest. A host
  with an empty volume gets it back at the first use. The files of the
  thread ship beside it, as those of the main chat do (ADR
  `the-workspace-ships-to-the-replica`).
- **One door.** `in_subthread` wraps a request of the socket or the owner
  hook. A thread takes messages, decisions and reads. Anything else goes to
  the main chat. The web page and `lg chat --thread` use the same door.

### The main chat gives the jobs

- **Three tools.** `threads` opens a thread, writes to it, stops it and
  archives it. `read_thread` lists the threads, or reads the turns or one file
  of a thread. `take_thread_files` merges the files back. Only the daemon of
  `lg serve` has them. A side thread does not, so threads never nest.
- **A message waits on disk.** Each message of the main chat is a row in
  `subthread_asks` with the key of its tool call. The call returns at once,
  and the thread runs its messages in order. A restart goes on with them.
  A thread with a queued message cannot be archived, even before its turn starts.
- **A report is a wake.** A turn that the main chat asked for ends with a wake
  that is due now, so the main chat goes on by itself. The report has no
  place in the count of chained wakes. A failed turn reports failure, never
  an earlier answer. `read_thread` shows `last_error` beside the turns when
  the last call failed, even if it left no turn in the transcript.
  A turn that the owner asked for gives
  no report: the owner reads the answer in the thread. With `[tools] plans`
  off there is no wake, and the main chat reads the thread itself.
- **The owner's threads stay with the owner.** The main chat reads a thread
  that the owner opened, and writes there only while the owner watches (ADR
  `the-main-chat-writes-to-the-threads-of-the-owner`). "Send to main chat" puts a
  message in the box of the main chat that names the thread, and the owner
  sends it. `lg threads send 3` does the same.
- **No thread has more rights than the run that asked.** A turn that a
  heartbeat asked for has the rules of a heartbeat. The kernel `attended`
  says so.
- **The marks travel with the text.** A message brings the marks of the main
  chat, outside text and colleague, and the thread keeps them. The kernel
  `joined` proves that no mark gets lost. The Rule of Two reads the flow
  labels of the engine, so the run gets the label too: at its start, or with a
  peer message that the engine labels and refuses. A message whose label
  does not arrive does not run.
- **A report brings no outside text.** A wake marks no chat. So the report of
  a thread that holds outside text gives no answer and no file name. The main
  chat reads it with `read_thread`, which sets the mark.
- **A merge has a base.** A thread keeps the files that it started with, or
  those of the last merge, because the engine deletes old snapshots. The
  merge compares three sides with `swarm::three_way`. A file that both
  sides changed changes nothing until the main chat names a side for it.
  The kept files live in the workspace folder of the thread, so they ship to
  the replica with its other files.
- **A thread starts with the files of now.** The engine commits the files of
  a turn at its end. So the call that opens a thread keeps the files of its
  own turn, and the thread starts with those.
- **A loop is refused, not a number.** The same brief while its first thread
  is not archived, and the same message to one thread within an hour, are
  refused. A message dropped before its turn does not count.
- **A stop ends the turn soon, not at once.** A turn that runs calls no more
  tools. A turn that waits for the owner ends, with its request. Messages that
  wait are dropped, and no report comes.

### Each thread has a checkout of a project

- **A linked worktree.** The checkout of thread 3 is `app_3` beside `app`. It
  has a HEAD and an index of its own, and it shares the objects and the refs
  of the git folder `.git/app`. So a thread clones nothing, and the threads
  and the main chat write one project at the same time.
- **`lg` writes the worktree folder.** `git worktree add` puts a `.git` file
  in the checkout, where the assistant can write. `lg` names the git folder in
  the environment instead, as it does for the main checkout. The worktree is
  locked, so git never removes it.
- **The refs take one writer.** A fetch and a push move the shared refs. A
  call that comes meanwhile waits for them.
- **A topic belongs to who pushed it last.** A push replaces a branch, so two
  threads with one topic could drop each other's commits. A thread that did
  not push the topic last pushes it only when its checkout holds the commits
  of the branch. `project_sync` with the topic brings them. The kernel
  `pushes` says so.
- **Work goes back by branch.** `take_thread_files` merges the workspace files
  only. A thread hands over code as a branch or a PR.
- **No work gets lost.** An archive removes the checkout only when git knows
  no change in it and a branch of the remote has each commit. Another checkout
  stays until the owner restores the thread. `project_drop` in the main chat
  refuses, and names the threads, while one has such work.
  A removal waits for a write that is on its way, and then counts it.
  Before removing a linked checkout, verify that a current remote branch
  has its commits. Cached tracking refs alone do not establish this. If the
  remote or its history cannot be verified, keep the checkout. This is a
  point-in-time check, not a guarantee against a later remote deletion.
- **A project Sprite keeps one work tree.** A project with `sprite = true` has
  its files on its own Sprite, which has one work tree. There one conversation
  writes at a time: the first write of a turn takes it, `run_code` too, and
  another conversation gets an error that names the holder. The end of the
  turn lets go, or the end of the last job that it left there. A thread with a Sprite of its own shares
  nothing (see the amendment below).

## Consequences

- The feature `subthreads` is on by default. A build without it has one
  conversation, and the requests answer that it is off.
- **Memory.** Eight threads in a turn at once added 47 MB to one `lg serve`,
  so about 6 MB for each. The allocator keeps part of it after the turns. One
  thread that ran 360 turns held the process at 90 to 100 MB of its own pages
  from the 80th turn on. The main chat alone held 60 MB after 60 turns. This
  is a debug build on one machine, with a stub model.
- Each report starts a turn of the main chat, and that turn costs tokens.
- `read_thread` marks the main chat even when the thread holds no outside
  text, because the label of a tool is fixed.
- The files of a thread that the owner opened go back when the owner asks the
  main chat to take them.
- Two conversations can write the memory at once. The store keeps one writer,
  so a write waits for the other one, as it does for a reflection.
- Each thread that codes adds the files of one checkout to the disk, and its
  builds. The build sweep finds them, as it finds those of the main checkout
  (ADR `old-builds-leave-the-disk`).
- A background job that a thread starts wakes the main chat at its end.
- An approver on Slack or Discord gets the notice of a request of a thread
  since ADR `a-side-thread-asks-in-the-chat`. The pages, `lg approvals` and
  the zerg inbox show it too.
- A call of a thread that waits for a connect goes on once the account
  connects, since ADR `a-side-thread-goes-on-after-a-connect`.
- The diary, the history and the rhythm read the main chat only. The spend
  counts the threads.

## Amendment: a project Sprite and wakes for a thread

2026-12-28. A thread can have a project Sprite of its own, and then it shares
no work tree. The end of a job and a failed check now wake the thread that did
the work. Read
[ADR: A side thread can have a project Sprite of its own](a-thread-with-its-own-sprite.md).

## Showing a failed turn (#762)

`lg threads` marks an idle thread whose last turn failed. It still takes a
message. A successful turn clears the mark. The list needs no error text
and opens no thread runtimes. Live activity names the work of `note`,
`read_main_chat` and `list_plans` without showing their arguments.
