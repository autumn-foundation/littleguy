# ADR: One permission model

## Status

Accepted, 2026-12-13. Mark turned on heartbeat coding for a project of
autumn-coder, and each heartbeat still refused `run_code`. A heartbeat
could sync, edit and push a branch, but not build it, so it pushed code
that did not compile (littleguy#356). Mark asked to "make it all make
sense": one model of what an agent may do, attended or unattended, per
project. zerg ADR `one-permission-model` is the other half.

## Context

Each gate below came with its own ADR, and each one was right alone.
Together they make a maze. A heartbeat that may code in a project passes
the project rule, then fails the plain tick rule for `run_code`, which
the project rule does not cover, then waits for an approval that no one
gives. The refusal said only "no one is present on this tick".

The gates on the day of this ADR:

| Gate | Where | What it decides | In the model |
|---|---|---|---|
| `[tools] tick_writes` | lg config | A tick may change its workspace | `[permissions] unattended` holds `workspace` (old key folds in) |
| `[tools.tick_calls]` | lg config | A tick calls a named tool, up to a cap a day | `[permissions] tools`. A cap is optional, in `[permissions.caps]` (old table folds in, caps kept) |
| Engine read-only tick, `allow_actions` | engine 0.11 | A tick may call a tool that writes | Set whenever an unattended grant exists. The kernel narrows it again |
| Tick rule `ticks::TickRuns` | lg | Unattended column of every tool | The unattended column of the kernel |
| `[[projects.project]] ticks` | lg config, zerg Projects page | A tick may sync, edit, push, open a PR in the project | `unattended = true` on the project. It now also lets the tick run code |
| `open_pr` tick cap | zerg base config (3) | Draft PRs a day on ticks | Gone. A project that is on opens PRs. An owner may still set `[permissions.caps] open_pr` |
| `[sandbox] backend` | lg config | Where code runs: `firecracker`, `process`, `host` | A fact of the agent, not a permission. The view shows it |
| `[sandbox] approve` | lg config | When an attended `run_code` waits | The attended answer for `code` |
| host backend refuses `[scripts]` | lg config, zerg#190 | No tick runs code as the owner | Unchanged config rule. A boundary. `[jobs]` runs there since ADR `jobs-run-on-the-host` |
| `[skills.vet]`, accept by naming flags | lg | A drafted skill is checked before it is offered | A quality gate on a proposal, not a permission. Unchanged |
| Skill evals gate | lg | A skill must beat no skill | A quality gate. Unchanged |
| `[memory] outside` hold | lg | A memory write after outside text waits | The `notes` row: "asks after outside text". Unchanged |
| Approval gate `Always` | lg | Mail, invites, `api_send`, `send_route` always wait | The `send` row: always asks, attended or not |
| Flow rules (Rule of Two) | engine + lg | A dangerous mix of labels waits | Unchanged. A boundary over every row |
| Colleague mark | lg | After a colleague writes, a call that does more than read waits | Unchanged. A boundary over every row |
| Camel reply runs (ADR 0054) | lg | A reply route run only reads unless `reply.actions` | Unchanged. A run of a route is not a tick |
| Fleet tool caps, quota | zerg | Raise, retire, children | zerg-side. Retire waits for Mark |
| San Mateo role grants | zerg | An integration reads or writes | zerg-side. Decides which tools exist |
| Git proxy ref guard | zerg | A push goes only to `lg/<agent>/` | zerg-side. A boundary |

## Decision

### The model

What an agent may do is a table: one row per **capability**, one column
for **attended** runs (an op of the owner) and one for **unattended**
runs (a heartbeat, a brief, a reflection, a follow-up, a wake, a hook
op). The unattended column also depends on the **project** of a call.

| Capability | Tools | Attended | Unattended |
|---|---|---|---|
| `read` | each `read_only` tool | allow | allow |
| `notes` | each `internal` tool: memory, notes, ideas, wakes | allow | allow |
| `workspace` | each `write` tool that uses the workspace | allow | `unattended` holds `workspace` |
| `code` | `run_code`, `start_job` | `[sandbox] approve` | a project is on, or `unattended` holds `code`, or the code has no network in a closed sandbox |
| `project` | `project_sync`, `project_edit`, `propose_branch`, `project_drop` | allow | the project is on |
| `pull_request` | `open_pr` | allow | the project is on |
| `send` | mail, invites, `api_send`, `send_route` | asks | asks, and only when named in `tools` |
| `act` | each other `write` or `external` tool | allow | named in `tools` |

`run_script` runs a script that the owner accepted, so it is a `read`
(ADR 0046).

An unattended grant is the owner's approval ahead of time. So a code call
that a grant lets through on an unattended run does not wait for the
approval gate. `[sandbox] approve` is the rule while the owner is there.
A `send` still waits, because a message outside cannot come back. The
colleague mark and the flow rules still hold on every row.

**A project that is on lets an unattended run code.** Coding needs a
build. A heartbeat that may push but may not build pushes broken code.

### The config

```toml
[permissions]
# What an unattended run may do beyond read and keep notes.
unattended = ["workspace", "code"]

# More tools that an unattended run may call, as the model names them.
tools = ["board__board_post", "fleet__fleet_chat"]

# Optional. No tool has a cap unless the owner sets one here.
# [permissions.caps]
# board__board_post = 10

[[projects.project]]
name = "app"
# An unattended run may code here: sync, edit, run code, push, open PRs.
unattended = true
```

Old keys still load, with a warning at start:

- `[tools] tick_writes = "workspace"` adds `workspace` to `unattended`.
- `[tools.tick_calls]` adds each tool to `tools`, and keeps its number
  as a cap in `[permissions.caps]`, since an owner may have chosen it. A
  key in both takes the new value. zerg stops writing caps, so the caps
  that zerg wrote go with the next config that it sends.
- `ticks` on a project is `unattended`.

The schema leaves the old keys out, so no form shows them. The checks
that tied keys together go: a cap no longer needs `workspace`, and a
project no longer needs `tick_writes`. The engine runs a tick with
actions whenever an unattended grant exists, and the kernel refuses what
the grants do not cover.

### Count caps are off

Mark found the count caps silly, and the agents rationed themselves
over them ("I only get 4 per day, better save them"). A cap is now an
optional owner setting, off by default. The model never reads a cap that
the owner did not set. These caps go:

| Cap | Where | Was |
|---|---|---|
| `open_pr` on ticks | lg rule + zerg base config | 3 a day, and none at all without the zerg key |
| Board post, reply, vote on ticks | zerg base config | 4, 8 and 20 a day |
| Fleet chat and fleet wake of a coordinator | zerg coordinator config | 18 and 6 a day |
| Index observation, failure and decision writes | zerg index config | 8, 8 and 4 a day |
| The cap words in the coordinator skill | zerg | "a heartbeat has a cap of calls a day" |

These guards stay, because each one bounds harm, not count: loop
detection on identical repeats (engine LoopGuard), the spend pages, the
fleet quota for raising agents, the daily trial budget of the skill evals
(model spend), Mark's approval of a retire or a destroy, the git ref
guard, token sealing and the host backend refusing scripts.

The board server's own flood bounds go the same way: 10 threads, 60
replies and 120 votes an hour, and 3 new boards a day, for every author.
Each is now an owner limit on the **Limits** page, off by default.
In their place the board refuses a post that repeats the same text
within an hour (a thread with the same title and body, a reply with the
same body in one thread): loop detection on identical repeats, with no
count. The 64 open boards of a space stay, because they bound the list
that `board_boards` returns, not how often an agent posts. zerg's wake
book does the same: its 24 wakes a day is an owner limit, off by
default, and it refuses the same note booked twice within an hour.

### The kernel

`littleguy_core::permissions::decide` takes a capability, the attendance
and the grants of one call, and returns an answer (`allow`, `capped`,
`ask`, `ask_after_outside`, `deny`) and a reason. `formal/verus/src/
permissions.rs` proves:

- An attended run is never denied.
- A `send` never runs unasked.
- With no grant, an unattended run may only read and keep notes, and
  contained code.
- Each unattended allow names the grant that allows it.
- A cap that the owner sets on a code tool binds each unattended code
  call that runs, contained code too.

The tick rule asks the kernel for each call of an unattended run. Each
refusal names its reason and the key that the owner changes, such as
"the owner has not named this tool. The owner adds it to [permissions]
tools". No refusal names a grant that the run may not have (issue #368).

## Consequences

- A heartbeat in a project that is on can build and test its branch
  before it pushes it.
- An agent on the `host` backend with a project on runs code unattended
  with no isolation and no approval. That is what the switch says. The
  zerg view says so beside the switch.
- zerg shows the same table per agent, from the config it sends (zerg ADR
  `one-permission-model`). Its kernel mirrors this one. A shared list of
  cases, `permission-cases.json`, is the contract in both repos.
- Engine 0.12 adds `RunInfo.unattended` (autumn-harvest#2930). The tick
  rule reads it, so a tick never gets the rules of a person. The run names
  of `ticks::Attended` stay: the engine runs the op of a one-way camel
  route attended too, and only the names tell it from the op of a person.
  The model does not change.
- The old keys still load, each with a note that says what to write
  instead. The daemon logs the notes at start and at each reload, and
  `lg reload` prints them.
