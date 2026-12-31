# ADR: A heartbeat hands goals to side threads

## Status

Accepted, 2026-12-31. Mark asked for it. It builds on ADR
`a-littleguy-has-side-threads`.

## Context

A heartbeat works on its due goals one after the other, in one conversation
and under one time limit. The main chat has the tool `threads`, and a
heartbeat may call it. In practice it almost never does. The traces of the
last week of 2026 show one such call outside the coordinator of the coding
sessions.

The description of `threads` says what a side thread is for. But the
heartbeat reads its goals later, from `list_plans`, and nothing there speaks
of threads. The catalog can hide `threads` too.

## Decision

**The answer of `list_plans` holds the hint.** When more than one goal is
due, `lg` adds the field `side_threads` to the answer. It says to check the
small goals here, and to give each goal with many steps to a side thread of
its own.

- **Two due goals or more.** One goal has nothing to run beside it. With none
  or one due, the answer stays as it was, so such a heartbeat costs no more
  tokens. A heartbeat that the precheck ends never reads its plans.
- **Only an unattended run.** A person who asks for the plans gave no work.
- **Not beside a due wake.** Then the tick came for the wake, such as the
  report of a thread. The next heartbeat takes the goals.
- **Only the main chat.** A side thread has no `threads` tool, so threads
  still never nest.
- **The model decides.** Code cannot tell a small check from long work. There
  is no count limit and no new setting.
- **The goal says who has it.** The hint asks for a `goal_progress` note with
  the number of the thread. The note moves the next check, so the next
  heartbeat does not give the goal away again. When the check comes back and
  a note names a thread, the hint says to go on in that one.
- **One writer stays one writer.** A project with `sprite = true` has one work
  tree for the main chat and the threads that it opens. The hint names these
  projects, and says to keep the goals of one of them together. A second
  writer would only get an error that names the holder.
- **The hint is text of `lg`.** It holds no word of a goal, so text from
  outside cannot change it. It grants nothing: a thread that a heartbeat
  opens has the rules of a heartbeat.

The engine keeps the answer of the call, so a replay reads the same hint.

## Options

| Option | Result |
| --- | --- |
| Say it in the prompt of the heartbeat | Rejected. Each heartbeat would pay for it, and an owner's own prompt would miss it |
| Say it in the description of `threads` | Rejected. The catalog can hide it, and each message would pay for it |
| Let `lg` open a thread for each due goal | Rejected. A small check would cost a whole conversation |
| Put it in the `fits` field of the context gate (ADR `a-tick-asks-the-gate-too`) | Rejected. That field speaks of one piece of work, and needs `[gate]`. This hint is about all of them |

## Consequences

- The model can still ignore the hint. The spans of `threads` show how often
  it follows.
- Each thread costs model calls of its own, and its report starts a turn of
  the main chat.
- The list of plans holds text from outside, so the thread starts with that
  mark. Its report then names the thread only, and the main chat reads the
  answer with `read_thread`.
- A run of a camel route is unattended too, so it can read the hint when it
  lists the plans.
