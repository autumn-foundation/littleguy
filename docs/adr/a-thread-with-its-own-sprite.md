# ADR: A side thread can have a project Sprite of its own

## Status

Accepted, 2026-12-28. Mark asked for a coding session: "I pick new session,
pick the repo, it sets up a sprite with a harvest agent run and starts
working on that prompt". He accepted the design in zerg ADR
`coding-sessions` ("Design looks good, build it!"). This is the littleguy
half.

## Context

A coding session is a side thread (ADR `a-littleguy-has-side-threads`) that
works on one project. A project with `sprite = true` has one project Sprite
and one work tree there (ADR `a-project-runs-on-its-own-sprite`). So one
conversation at a time could change that project, and two sessions in one
repository would wait for each other.

zerg can now make a project Sprite for one thread. Its ops take
`?thread=<number>`, and a call for a thread with no Sprite gets a 404.

A session also has to go on by itself. The end of a job and a failed check
woke the main chat, not the thread that did the work.

## Decision

**A thread names its project when it opens.** `subthread_open` takes an
optional `project`. It must be a project of the config with `sprite = true`.
The store keeps the name on the thread, and it never changes. Each call of
that thread to zerg for that project names the thread. A thread with no
project works as before.

**Such a thread has its own work tree and its own marks.** The marks are the
refs that say what the Sprite has: its base commit and its checkpoints. The
shared Sprite keeps `refs/lg/box`. The Sprite of thread 3 has
`refs/lg/seat/3/box`. So a sync of one thread moves no base of another one.
The kernel `tree_seat` picks the work tree of a conversation. Verus proves
that two threads with their own Sprites never share one, and that none of
them shares the one of the main chat.

**Each git call of such a thread names it.** The header `Zerg-Thread` goes
with the token to the git proxy of zerg. So zerg can say which session made
a branch. An older zerg ignores the header.

**Such a thread holds nobody out.** The hold of a project protects a shared
work tree. The refs of the git folder still take one writer at a time. A
send of a large repository to the thread's own Sprite does not keep that
lock, because the marks belong to the thread alone.

**A thread that ends keeps its git records until its Sprite is gone.** The
tidy asks zerg. A 404, or a Sprite with no change, removes the records. Any
other answer keeps them, so unpushed work is never forgotten. A job that runs
there, or a command, can still write a change, so while it runs only the 404
removes them.
`project_drop` of the main chat follows the same rule. lg never asks
zerg to destroy a Sprite.

**The end of a job wakes the thread that started it.** This holds for each
side thread, with or without its own Sprite. The wake is a message in the
queue of the thread. So a build in the background (ADR `background-jobs`)
never holds up a thread. After a restart, the main daemon follows the job at
the Sprite of its thread, and rings the bell of that thread.

**A failed check wakes the thread that pushed the branch.** The fleet wake of
zerg may name the repository and the branch as `check`. lg finds the thread
in its own push record. With no such thread, or with an archived one, the
wake goes to the main chat as before.

**lg writes the whole text of both wakes.** It holds no word of zerg, GitHub
or a tool, so it brings no mark of outside text. The tools that it names give
the details, and mark what they read.

**The spans of a session name it.** Each job, model and tool span of a thread
with its own Sprite has `lg.session` (`session-<number>`) and
`lg.repository`. zerg and the index can then join the messages of one
session.

**An MCP call of a session names it too**, as W3C baggage in `_meta`:
`lg.session=session-<number>`. The spans of a turn leave after the turn, so
zerg cannot join a write to its session by the trace. A server that does not
know the field ignores it.

**The mutant gate does not measure the branch of such a thread.** Its runner
(ADR `mutants-run-in-shards`) works on the shared project Sprite, and the
project may have none. A run on the Sprite of the thread would keep it awake
for hours after the work ended. The answer of `propose_branch` and the body of
the PR say that the gate did not run.

## Consequences

- A woken turn is unattended. It codes only in a project with
  `unattended = true`. In another one it can read and report.
- A turn that an owner's thread runs after a wake sends no report to the main
  chat. A thread that the assistant opened does report.
- An older zerg does not know `?thread=`. Such a zerg must not open a
  thread with a project.
- An older lg refuses a fleet wake with `check`, so zerg sends the field only
  to an lg that knows it.
- The tests use a fake zerg with real git. No real Sprite has run this yet.

## Alternatives

| Option | Result |
|---|---|
| A linked worktree per thread on the shared Sprite | Rejected. The builds of all sessions would share one memory and one disk, and one could kill the others. |
| An agent per session | Rejected in zerg ADR `coding-sessions`. Each one costs an always-on `lg serve`. |
| A wake of the main chat that names the thread | Rejected. The main chat would only pass the message on, and pay a turn for it. |
| `project` on a thread, with a Sprite of its own | Accepted. |
