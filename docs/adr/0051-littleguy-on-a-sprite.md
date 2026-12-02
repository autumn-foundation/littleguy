# ADR 0051: littleguy on a Sprite

## Status

Accepted, 2026-12-01. It corrects ADR 0015, ADR 0016 and ADR 0017, and the
Sprite parts of the Claude Doc "littleguy on a fleet: design". Amended
2026-12-02: the owner proposes a control plane on a Fly Machine, with the
web UI as the main way in. The section "The control plane" has the
proposal. The owner decided its two choices on the same day.

## Context

The spike of 2026-11-10 (ADR 0015) measured one Sprite from the outside.
The plans after it read more into that spike than it showed. On
2026-12-01 we read the Fly Sprites documentation:

- [Keeping Sprites running](https://docs.fly.io/sprites/keeping-sprites-running)
- [Lifecycle](https://docs.fly.io/sprites/concepts/lifecycle.md)
- [Services](https://docs.fly.io/sprites/concepts/services.md)
- [Networking](https://docs.fly.io/sprites/concepts/networking.md)
- [Checkpoints](https://docs.fly.io/sprites/concepts/checkpoints.md)
- [Working with Sprites](https://docs.fly.io/sprites/working-with-sprites.md)

The documentation says this:

- **Activity keeps a Sprite running.** Activity is an exec or console
  session, an open inbound TCP connection, or a held task. An idle Sprite
  pauses after "about 30 seconds today". A service alone does not keep it
  running.
- **A pause is warm or cold.** A warm pause freezes the VM with its memory.
  It resumes "mid-thought" in 100 to 500 ms. A Sprite that stays idle
  falls to cold. A cold Sprite drops its memory, and its services start
  fresh in 1 to 2 s.
- **Every pause drops each open TCP connection,** warm or cold.
- **A process from `sprite exec` or `sprite console` stops when the Sprite
  sleeps.** A service starts at each boot and restarts after a crash.
- **A task holds the Sprite running.** A process puts a task on
  `/.sprite/api.sock` (`PUT /v1/tasks/<name>` with an `expire` of at most
  one hour) and refreshes it. The Sprite runs while one task is live, and
  bills compute for that time. The page names agents at work and
  outbound connections, such as websockets, as the use. It proposes this
  shape: "a Service launches the agent, the agent registers a task while
  it's working."
- **The disk is durable.** It is ext4 on an NVMe cache over durable
  object storage, and "the filesystem syncs to it continuously". "SQLite
  works in every mode." A pause does not touch it. A checkpoint saves the
  disk. A restore overwrites the disk, and a destroy deletes it.
- **The URL is private by default.** Only members of the org, with an org
  token, reach it. `sprite config update --url-auth public` opens it to
  anyone. The URL routes to port 8080, or to the `--http-port` of one
  service.
- **The documentation names no scheduler.** A Sprite does not wake itself.
  Only a request to its URL is documented as a wake.

## What the earlier records got wrong

| Claim | Where | Correction |
|---|---|---|
| A Sprite pauses about 60 s after the last inbound request. | ADR 0015, ADR 0016, F4 (#24), the design doc, `web/hooks.rs` | The documentation says about 30 s, and "today". Do not design to the number. |
| A pause is one state. | All of them | A warm pause keeps memory. A cold pause drops it. The 17.2 s wake of the spike was most likely a cold start. |
| "A run that the pause cuts goes on at the next wake." | ADR 0016 | A pause drops the model call in flight. A cold pause loses the run in memory. The engine runs it again from its history, but only at the next wake, which can be hours later. The owner then gets a late reply. |
| A Sprite stays awake about a minute after a hook, "which covers most runs". | ADR 0016 | A run must not depend on the idle window. A task holds the Sprite for exactly as long as the run needs. |
| An outbound socket cannot keep a Sprite awake, so the gateway and Socket Mode need another host. | ADR 0015, ADR 0016 | A task keeps it running, outbound sockets included. Socket Mode on a Sprite is possible. It costs compute for every hour, so it is a cost choice, not a limit. |
| A Fly Sprite can lose its volume. | ADR 0017, the design doc | The disk is durable object storage, synced all the time. A pause, a cold boot or a crash keeps it. A destroy or a restore loses it. |
| A Sprite volume is the unit of failure. | The design doc | The Sprite is not a volume that dies with its host. The replica still serves to move a tenant to another host, and to protect a host that is not a Sprite. |
| A Sprite has a public URL. | ADR 0016 | The URL needs an org token by default. Slack and a cron outside cannot send one. Set `--url-auth public`. The hook token and the Slack signature then guard each hook, as ADR 0015 and ADR 0016 require. |
| The leader is "one machine that stays up". | The design doc, F3 (#23) | Nothing keeps a Sprite up without activity. An always-on leader on a Sprite must hold a task for ever, and pays for each hour. Its wake sweep is a timer, and a timer stops when the leader pauses. |
| `lg serve` runs on a Sprite. | ADR 0015, the README | Nothing said how. A process from `sprite exec` stops at the first sleep. After a cold pause, nothing answers on port 8080. |

## Decision

- **`lg serve` runs as a Sprite service.** Create it with
  `sprite-env services create lg --cmd lg --args serve --http-port 8080`.
  A cold boot then starts it again, and the URL routes to it. The README
  shows the command.
- **The URL stays private when only the org calls it.** The control plane
  below calls each Sprite with an org token, so the default URL auth fits.
  A caller outside the org, such as Slack or a cron elsewhere, needs
  `sprite config update --url-auth public`. Each hook then checks its
  token or its Slack signature, and `[hooks]` keeps the pages off a
  public bind.
- **`lg serve` holds a task while it works (M5.5).** It holds the task
  `lg-runs` while a run is in flight or a hook is open. It refreshes the
  task every minute with an `expire` of five minutes, and deletes it when
  the runs block. A crash then costs at most five minutes of compute. It
  holds no task on a host without `/.sprite/api.sock`. Until M5.5 ships,
  a run that outlasts the idle window can be cut, as the table says.
- **A wake re-opens each connection.** Every pause drops the connections.
  The model client, the Slack client, the replicator and a control
  database must connect again on the first call after a wake.
- **Timers still need a tick from outside.** No scheduler wakes a Sprite.
  A cron calls `POST /hooks/tick`, as ADR 0015 says.

## The control plane

Proposed 2026-12-02. The owner asked for one always-on Fly Machine that
runs an autumn-web app to manage the fleet. It replaces the leader of the
design. The leader was a Sprite, so it had to hold a task for ever. A
Machine with auto stop off stays up, and its clock runs.

- **The web UI is the main way in.** Slack becomes optional. An owner
  signs in to the control plane, and each page forwards to the Sprite of
  that owner. The forward wakes the Sprite.
- **The control plane calls each Sprite with an org token.** So each
  Sprite URL stays private. `lg serve` needs an owner request hook for
  this, because its pages serve only on loopback today (ADR 0015).
- **It runs the Sprite lifecycle.** It creates a Sprite for a new owner,
  installs the `lg` service, and destroys a Sprite that is no longer
  needed. A destroy deletes the disk and its checkpoints for good, so it
  waits for owner approval, after a last ship to the replica.
- **It runs the wake sweep and the operator agent.** Its timers fire, so
  it ticks each tenant at its next deadline (F4) with no cron outside.
  The operator agent stays off the hosts that it manages, as the design
  wants.
- **It holds the control database.** The ownership table, the tenant
  index and the wake times live there, not on a Sprite.
- **An agent books its own wake there.** The control plane serves an MCP
  server, as the supervisor of agent-mud does (its ADR 0005 and ADR
  0008). `fleet_wake_me(minutes, note)` books a wake in a durable wake
  book on the control plane. `fleet_cancel_wake(id)` drops one. The
  bearer token of each tenant names it, so no tool takes a tenant
  argument. At the due time the control plane calls the Sprite, and the
  wake carries the note back as `untrusted_text`. The limits follow
  `mud_wake_me`: 1 minute to 7 days ahead, at most 5 pending, a daily
  cap, and a note of at most 280 characters. A booking answers ok only
  after its row is written.
- **The local `wake_me` is not enough on a Sprite.** It arms a timer in
  the runtime, and a paused Sprite fires no timer. So on a fleet the
  model sees `fleet_wake_me`. The server effect is `internal`, so an
  unattended tick may book a wake, as the world server of agent-mud
  allows. The wake it books runs with the usual unattended rules.

The owner chose on 2026-12-02: only the private network of the org
reaches the control plane. It has no public URL and no sign-in of its
own until an owner outside the org needs one. Each Sprite must reach the
control plane for `fleet_wake_me`. The Sprite docs do not say if a Sprite
joins the private network of the org, so F3 checks that first. If a
Sprite cannot join it, the control plane goes public, and F3 builds the
autumn-web auth in from the start: a sign-in for owners, and a bearer
token per tenant for the MCP server.

## No standby on Sprites

The owner chose on 2026-12-02. The disk outlives every pause and crash,
so F5 guards a smaller risk than the design assumed. The fleet keeps the
replica, for a move to another host and for hosts that are not Sprites.
It drops the standby from the Sprite plan. The control plane takes a
checkpoint of a Sprite before each upgrade. F5 becomes a move drill: the
control plane moves a tenant to a new Sprite through the replica, with
fencing, and no message is lost.

## Consequences

- F3 becomes the control plane on a Fly Machine. F4 moves onto it, with
  `fleet_wake_me`. F5 becomes a move drill.
- ADR 0015, ADR 0016 and ADR 0017 keep their decisions. Each one names
  this ADR for the facts that it got wrong.
- The documentation does not say if the Sprites API or `sprite exec` wakes
  a Sprite. The spike woke one through the API, so that stays a
  measurement, not a promise.
- The 30 s window can change. Nothing in littleguy depends on its length
  once M5.5 holds a task.
