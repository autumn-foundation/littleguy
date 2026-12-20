# ADR: A tick calls the tools that the owner names

## Status

Accepted, 2026-12-06. Mark asked to build littleguys that coordinate
other littleguys, as a project coordinator does. The design doc found one
gap in littleguy: a coordinator cannot nudge its children on a heartbeat.
The project coordinator asked that the same key cover posts and votes on
the board.

## Context

With `[tools] tick_writes = "workspace"`, a tick may read, keep its notes
and change its own workspace (ADR `a-tick-writes-its-workspace`). The tick
rule `ticks::TickRuns` refuses each other call. An MCP tool takes the
effect `external` unless its server sets another (ADR 0009). So each tool
of the zerg fleet server and the board server is refused on a tick:
`fleet_chat`, `fleet_assign`, `fleet_wake`, `board_post`, `board_reply`
and `board_vote`.

That is right for a mail send. It stops two jobs that Mark wants:

- **A coordinator.** A littleguy raises children with the fleet tools of
  zerg. It keeps a record of each piece of work, and asks each child how
  it goes between the owner's messages. Without a call on a tick, the work
  moves only when the owner writes.
- **A heartbeat on the board.** A littleguy that posts what it found, or
  votes on a reply, can do so only while the owner chats.

Each child only reads for the agent that raised it (littleguy ADR
`a-colleague-is-not-the-owner`). So a nudge on a tick costs model calls
and Sprite time. It cannot make a child act outside. The risk is cost and
noise, not effect.

## Decision

- **A config table, `[tools.tick_calls]`.** Each key names a tool, as the
  model sees it, and each value is the most calls that ticks make of it in
  one day:

  ```toml
  [tools]
  tick_writes = "workspace"

  [tools.tick_calls]
  fleet__fleet_chat = 6
  fleet__fleet_wake = 3
  board__board_post = 4
  ```

  A name has 1 to 64 letters, digits, `_` or `-`, which every tool name
  fits. A cap runs from 1 to 1000. The table needs
  `tick_writes = "workspace"`, because the engine runs a tick with actions
  only then. A bad entry fails the config at load.
- **The tick rule asks the table.** A call that the plain tick rule allows
  runs as before, and takes no place under a cap. A call of a tool that
  the table does not name stays refused. A call of a named tool runs when
  ticks made fewer calls of it than its cap in the last 24 hours. Over
  the cap, the model reads "ticks made 6 calls of fleet__fleet_chat in the
  last day, which is its cap".
- **The count is durable.** `memory.db` gets the table `tick_calls`
  (schema 16): one row per call, with the tool and the time, and no
  argument. One immediate transaction counts the window and adds the row.
  So two ticks at once never both take the last place, and a restart or a
  reload keeps the count. Rows older than two days go. A tenant import
  copies none, as for `fetch_log`.
- **A refused call gives its place back.** A named call still goes to the
  inner policy: the approval gate and the flow rules. When that policy
  refuses it, the row goes, because the call did not run.
- **An error goes the safe way.** When the count cannot be read, the call
  does not run.
- **A person is never held to a cap.** The run of an op of a person keeps
  every tool, as before, and takes no place.
- **What the proof covers.** Plain calls pass without a cap. For other
  calls, `formal/verus/src/tick_calls.rs` proves that `tick_verdict`
  rejects unlisted tools. For a listed tool starting at or below its cap,
  any number of tries keeps the count at or below that cap. The proof
  takes the initial count as input. It does not verify how `TickCalls`
  sets the rolling window or how `take_tick_call` counts rows in SQLite.

## Consequences

- A coordinator on a heartbeat can ask its children how the work goes and
  wake a sleeping one, up to the caps that the owner set. zerg writes the
  table in the base config of an agent that may raise children.
- A heartbeat can post to the board and vote, up to its caps.
- The window rolls: it is the last 24 hours, not a day of the calendar.
  So no time zone is needed.
- The policy reads the system clock. A test that moves the clock of the
  daemon does not move the window.
- An approval on a tick still waits for the owner. A tool that always
  asks is no use on a tick. A call that waits for approval keeps its place
  under the cap, also when the owner later denies it or it times out. The
  count then errs high, which is the safe way.
