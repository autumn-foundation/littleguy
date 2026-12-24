# ADR: A tick writes its workspace

## Status

Accepted, 2026-12-06. Mark asked that a littleguy on its Sprite can write
files and do such work on its heartbeats.

## Context

A tick is a run that no person starts: a heartbeat, a brief, a reflection
or a follow-up that `wake_me` booked (ADR 0021, ADR 0022, ADR 0023). The
daemon arms each one with a `Control::SetHeartbeat`. The engine runs a
tick read-only unless the heartbeat sets `allow_actions`. littleguy never
set it.

So on a tick the engine refuses each `Write` and each `External` tool.
`write_file` and `delete_file` are `Write`. The model reads "this run may
only read data". A write that got past the check would still vanish: the
engine never saves the workspace after a read-only run (autumn-harvest
issue #2692). Only `Internal` tools keep anything on a tick: the notes in
`memory.db` (ADR 0029), ideas and goals, and the memory block. An
accepted script keeps what it changes, because `run_script` is `ReadOnly`
(ADR 0046).

autumn-harvest-agent 0.11 has nothing between the two. With
`allow_actions`, a tick may call every tool: a mail send, an API call,
code. And a tool policy cannot narrow a tick, because `RunInfo` does not
say that a run is unattended. The run id of a tick has the same shape as
the run id of an op: `<incarnation>:s<segment>`.

## Decision

- **A config key, `[tools] tick_writes`.** `"none"`, the default, keeps
  each tick read-only, as before. `"workspace"` lets a tick change the
  files of its own workspace. There is no value that gives a tick more.
  `"workspace"` needs `files = true`, or the config fails to load.
- **The engine runs the tick with actions.** With `"workspace"`, the
  profile heartbeat sets `allow_actions`, and each arm sets it too. The
  engine keeps the flag of an arm only when the profile sets it
  (`AgentHeartbeat::narrowed`). So a client that signals the agent cannot
  turn it on alone. The engine then saves the workspace after a tick.
- **The tick rule takes the actions back.** A policy, `ticks::TickRuns`,
  sits inside the read-only rule of the camel runs (ADR 0054). For a tick
  it allows a `ReadOnly` tool, an `Internal` tool, and a `Write` tool that
  uses the workspace. It denies each other call, with a reason that the
  model reads. So a mail draft, a calendar event, an API send, an MCP
  tool that writes and `run_code` stay refused. Each call that it allows
  still goes to the approval gate and the flow rules.
- **The daemon names the runs of a person.** Before it sends the op of a
  message, the daemon names the run that the op takes:
  `<incarnation>:s<segments>` of the state after the drive that ran each
  due tick. The live view uses the same guess. The daemon names the run
  only after the engine takes the op: a duplicate runs no op, so it names
  no run, or the next tick would take that name. With no state yet, the
  first run that asks the rule is the run of the op. A child run
  `<run>:<name>` belongs to its parent. Each run that the daemon did not
  name gets the tick rule.
- **An error goes the safe way.** A tick can still take the run that the
  daemon named, when it falls due between that drive and the op. The
  engine marks each tick as unattended (`RunInfo.unattended`, engine 0.12),
  so that tick still gets the tick rule. With a heartbeat or a follow-up
  due within five seconds, the daemon does not guess a run. The first
  attended run that asks the rule is the run of the op, so the op keeps
  every tool (issue #370). The names live in memory. After a
  restart, an op that was in flight gets the tick rule too. A person then
  sends the message again. No error gives a tick more than its workspace.
- **zerg turns it on.** The base config of each Sprite sets
  `tick_writes = "workspace"`. A Sprite is a machine of its own, and its
  workspace is the files of that agent.

## Consequences

- A heartbeat can keep a file of findings, a draft or a plan, and the
  next tick or the owner reads it.
- A tick still sends nothing outside. A brief still answers through its
  delivery, which is not a tool call.
- A wake that is armed when the key changes keeps its flag. With the key
  off, the profile drops the flag, so that tick is read-only. With the key
  on, that one tick is still read-only.
- Code on a tick follows its effect. The engine marks `run_code`
  `Internal` when its sandbox has no network and keeps the files of the
  host out. The tick rule allows such a call, and the approval gate
  decides it, as for a person. So with the sandbox work of ADR 0064
  (M5.19), `files = "private"` and `approve = "local"`, a tick can run
  code with no network and keep the result with `write_file`. Code with
  the network is `External`, and a tick never runs it.
- The run names stay beside `RunInfo.unattended` of engine 0.12. The
  flag tells a tick from an op. It does not tell the op of a person from
  the op of a one-way camel route, which the engine runs attended (ADR
  0054). The daemon names only the first, so the camel op keeps the tick
  rule.
