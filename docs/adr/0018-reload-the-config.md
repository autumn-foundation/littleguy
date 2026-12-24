# ADR 0018: Reload the config without a restart

## Status

Accepted, 2026-11-11. ADR 0035 makes a profile change reach the next
message. Amended, 2026-12-17: the profile sections apply now, through the
engine profile reload. Amended, 2026-12-24: a reload in an approval wait
names the sections that the waiting message does not see.

## Context

`lg serve` read `lg.toml` once, at its start. The owner wants to add a
camel route, allow a new Discord sender or change a schedule while the
daemon runs. A restart drops the open channel connections and the camel
context, so it is a poor way to change one line.

Most sections only shape the harness, the routing table, the schedules
and the camel routes. The daemon builds each of them from the config, and
it can build them again. A few sections start something at start: a
server, a socket, a backend or a database file. Those cannot change
without a restart.

autumn-harvest reads the agent profile once per run and records it in the
history. Replay keeps that read, also after a restart. So a new `system`,
`window` or `tools` does not reach a run that started before the change.
autumn-harvest 0.12 adds `Control::ReloadProfile`. The engine reads the
profile again and ends the run, so the next run uses the new profile.

## Decision

- **A pure kernel decides.** `littleguy_core::reload::merge` compares the
  running config with the new file. It returns the config to run and two
  lists of section names, in file order: applied and restart.
- **Live sections apply now.** `discord`, `slack`, `camel`, `memory`,
  `brief`, `heartbeat`, `skills`, `projects`, `permissions`, `approvals`,
  `flow`, `refine`, `council` and `runs`. The daemon builds the harness,
  the routing table, the schedules and the approver again, and registers
  the harness under the same names.
- **Profile sections are live sections.** `system`, `user`, `window`,
  `max_steps`, `max_request_bytes`, `clock`, `mask_tool_results_over`,
  `steady_window`, `compaction` and `tools` go into `Merge::applied`.
  After each reload that applies a section, the daemon sends
  `Control::ReloadProfile` to the assistant before the next op (ADR
  0035). Any applied section can change the harness, so each reload that
  applies a section sends the op. The op does not change a pause.
  The daemon sends the op itself, with its own idempotency key. The
  engine helper `sqlite::reload_profiles` makes its key from the
  millisecond, so it can drop a second reload in the same millisecond.
- **Restart sections keep their old value.** `owner`, `model`,
  `san_mateo`, `google`, `sandbox`, `scripts`, `jobs`, `mcp`, `ui`,
  `hooks`, `chat_relay`, `durability` and `telemetry`. The reload names
  each one that changed, so the owner knows to restart.
- **Camel routes change in place.** The camel context adds a route after
  its start. A reload stops and removes each route that is gone or
  changed, swaps the mapper, then adds and starts each new route. A daemon
  with no route starts camel at the first reload that adds one.
- **A bad file changes nothing.** The daemon parses the file, checks each
  new camel route and builds the new harness before it swaps anything. On
  an error it answers with the error and keeps the running config.
- **Two triggers.** A watch reads the size and the modification time of
  the file every 2 s and sends a reload when either changes. `lg reload`
  sends one at once and prints the answer. Only the owner may reload.
- **A retired key gets a note.** Each reload logs what to write instead of
  each retired key that the file still sets, and `lg reload` prints it.
- **A reload in a wait names what waits.** An op that waits for a decision
  finishes on the profile that it started with. `reload::profile_changes`
  compares that profile with the config that runs now, so the answer also
  names a change that the watch took before `lg reload`. The answer names
  `system`, `max_steps`, `max_request_bytes`, `compaction` and `tools`.
  `user`, `window`, `mask_tool_results_over` and `steady_window` wrap the
  model, so they reach the op at its next model call (ADR
  `a-smaller-window-binds-the-next-call`). `clock` stamps a message as it
  arrives (issue #487).

```mermaid
flowchart LR
    File[lg.toml] -->|stamp changed| Watch[watch, every 2 s]
    Cli[lg reload] --> Jobs[job loop]
    Watch --> Jobs
    Jobs --> Merge[reload::merge]
    Merge -->|live| Build[harness, routing, schedules, approver]
    Merge -->|camel| Camel[stop, remove, add, start routes]
    Build -->|before the next op| Reload[Control::ReloadProfile]
    Merge -->|restart| Kept[old value kept]
```

## Consequences

- A new route, sender, schedule or flow rule applies within 2 s of a save.
- A changed system prompt reaches the next message. `lg reload` names it
  with the other applied sections.
- A reload that applies only a live section, such as `camel`, also sends
  one profile reload. That costs one op with no model call.
- A change on the host that a restart section reads also waits. The
  reload names a new toolchain as `sandbox.toolchains` (ADR
  `sandbox-toolchains`).
- A route that changes stops and starts again, so an exchange in flight
  on it can end early.
