# ADR: An editor thread outlives a restart

## Status

Proposed, 2026-12-18, by the Nova persona run, for Mark's issue #494. It
waits for Mark.

Amended 2026-12-23, for issues #516 and #517: a thread with a message in
the conversation that goes on reopens, whatever its id names.

Amended 2026-12-24, for issue #590: a load also shows the turns that the
`window` dropped.

## Context

After Zed restarts, or after `lg serve` restarts, Zed reopens the last
littleguy thread. The bridge answered `initialize` with
`"loadSession": false`, so Zed showed "Loading or resuming sessions is
not supported by this agent." The owner had to start a new thread each
time. Yet the conversation never ended: it is still the one conversation
of the assistant, and a new thread goes on with it anyway.

ADR `the-assistant-in-an-editor` left `session/load` out: "A past
conversation cannot go on." That holds for a conversation that `/new`
ended. It does not hold for the conversation that goes on now, and an
editor session always attaches to that one.

The ACP spec (checked on 2026-12-18, `protocol/v1/session-setup`) says:

- A client calls `session/load` only when `initialize` answered
  `agentCapabilities.loadSession: true`.
- The request names `sessionId`, `cwd` and `mcpServers`.
- The agent replays the whole conversation as `session/update`
  notifications, `user_message_chunk` and `agent_message_chunk`, and
  answers the request only after the replay.

The daemon already has the two reads that a load needs:

- `Request::Conversations` lists the conversations of the web and the
  CLI. Each has an id, the `signal_seq` of its first turn, which stays the
  same across restarts. Exactly one entry is `live`: no `/new` followed
  it. Feature `history`.
- `Request::History` gives the text turns of the conversation that goes
  on, oldest first, with the clock line removed.

## Decision

- **A new cargo feature, `acp-load`**, on by default. It needs `acp` and
  `history`, and it turns on the feature `load` of `littleguy-acp`. A
  build without it compiles no load code, and `initialize` keeps
  `loadSession: false`.
- **A session id names its conversation.** At `session/new`, a bridge
  that loads asks `Conversations`. When one goes on, the id is
  `lg-conversation-<id>-<stamp>`. The stamp keeps two threads on one
  conversation apart. With no live conversation, or no answer, the id is
  the stamp, as before. A new thread never fails for want of an id.
- **A load compares two conversations.** `load::verdict`:
  - the id names the live conversation: the thread reopens;
  - the id names another conversation, or none goes on: the thread
    ended, unless the next point reopens it;
  - the id names no conversation (an older bridge, or a thread from
    before the first turn): the thread is unknown, unless the next
    point reopens it.
- **A message in the live conversation reopens a thread too.** The id of
  a session is fixed at `session/new`, and ACP cannot rename it. A `/new`
  in the thread moves the thread to the next conversation, but its id
  still names the one before (issue #516). A thread from before the first
  turn, or from an older bridge, names none (issue #517). So when the id
  does not reopen the thread, the load asks `EditorThread {session}`:
  whether a message of the thread came after the last `/new`. Each message
  id starts with `cli-acp-<session id>-`, also in a reopened thread, so
  the runtime database knows. If one did, the verdict is to reopen. The
  read walks back to the last `/new` and no further. An `lg serve` from
  before the request does not know it, and then the id alone decides.
- **A refusal names `lg history`.** Zed shows only the error, with no
  turns. So both errors say where the turns stay.
- **A purge does not end a thread.** The id of a conversation is the
  place of its first turn that the database keeps. `[runs] keep_days`
  purges old runs, so in a conversation that runs longer than that, the
  id moves on with no `/new`. The listing says `partial` when a purge
  took runs. When it is partial and lists no conversation that ended, the
  start of the live one is open: an id at or before its oldest kept turn
  still reopens, and so does any id when no turn of it is kept. A newer
  id never reopens. The one wrong reopen left: a thread whose own turns
  are all older than `keep_days`, in a conversation that a `/new` ended
  where the listing holds no turn of the editor or the CLI from before
  that `/new`. It reopens onto the current conversation, and it shows
  that conversation's turns, so the thread never claims turns that are
  not there.
  The two reads are apart, so the load reads `Conversations` again after
  `History`. A `/new` between them ends the load, and the thread never
  shows the turns of another conversation.
- **A load replays the last 200 turns.** A person turn is a user chunk,
  without the line that the daemon adds to an editor message
  (`load::unframed`). The assistant turns, prompted or not, are agent
  chunks. A longer thread first says how many older turns stay in
  `lg history`. The transcript holds only the last `window` messages, so
  a replay from `History` began in the middle and did not say so (issue
  #590). The load asks `EditorReplay {conversation}`: the turns of the
  window, and before them the turns of each kept op that the window
  dropped. A failed op leaves no turn in the transcript, so a replay
  never shows it. The daemon counts and cuts, so the answer holds at most
  200 turns. An `lg serve` from before the request answers with
  `History`, as before. Then the bridge answers with the modes, and sends the
  slash commands, as `session/new` does.
- **A reopened thread takes a new key for its message ids.** The ids are
  `cli-acp-<key>-<n>`. A new session keys them by its id. A reopened one
  keys them by its id and a new stamp. Otherwise its first prompt would
  reuse the id of the first prompt before the restart, and the daemon
  would answer `duplicate`.
- **Only the shared assistant loads.** `lg acp --run` opens a fresh
  assistant for each session, so it has no conversation that goes on. It
  keeps `loadSession: false`. So does `lg-acp` through zerg: zerg does not
  pass the two reads yet. Adding them to the editor allow list of zerg is
  a zerg change, outside this repository.
- **The proof.** Verus proves `verdict` and `replay_from`
  (`formal/verus/src/acp_load.rs`). A thread reopens exactly when it
  names the conversation that goes on, so it never reopens onto another
  one while the start of the live conversation is kept. After a purge,
  only an id at or before the oldest kept turn reopens. A replay holds at
  most its limit, ends at the last turn, and shows a thread that fits
  whole. A thread with a message in the live conversation always reopens.

## Alternatives

- **Reattach any id to the current conversation.** It is simpler, but a
  thread from before a `/new` would reopen with turns that are not its
  own, and the next message would go to another conversation than the
  thread shows.
- **A new owner request for the current conversation id.** It would
  also give an id to a conversation with no turn yet. The two reads that
  exist already answer each case that matters. A thread that starts
  before the first turn reopens by its message there.
- **`session/list`.** Zed can list sessions to offer them in its history.
  Only one session can go on, and the reopen covers the restart that
  issue #494 names. It can come later on the same kernel.
- **`session/resume`.** It is a draft. The same verdict can answer it
  once it is stable.

## Consequences

- A restart of Zed or of the container keeps the thread. The owner sees
  the turns again and types on.
- A thread now shows every turn of the conversation, from each channel,
  as the history does. A message from Slack shows as a user chunk too,
  while the window holds it. The kept turns before the window are those
  of the web, the CLI and the editor, as in `lg history`.
- A load reads each kept op of the conversation, as `lg history <id>`
  does.
- Each `session/new` of a bridge that loads costs one `Conversations`
  read, and each load costs two. A load whose id does not reopen the
  thread also costs one or two `EditorThread` reads. The read walks the
  clears and the turns of the runtime database, beside the loop (ADR
  0038).
- A thread whose last word is `/new` has no message in the conversation
  that goes on, so it does not reopen. That conversation has no turn of
  the thread to show, and a new thread goes on with it.
- A thread with no message at all, from before the first turn of a
  conversation, does not reopen. Its error says what to do.
