# ADR 0051: littleguy on a Sprite

## Status

Accepted, 2026-12-01. It corrects ADR 0015, ADR 0016 and ADR 0017, and the
Sprite parts of the Claude Doc "littleguy on a fleet: design". Amended
2026-12-02: the owner chose a control plane on a Fly Machine, in its own
repository, zerg. zerg ADR 0001 holds its design. The section "The
control plane moves to zerg" says what stays here.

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
- **The URL stays private when only the org calls it.** The zerg control
  plane calls each Sprite with an org token, so the default URL auth fits.
  A caller outside the org, such as Slack or a cron elsewhere, needs
  `sprite config update --url-auth public`. Each hook then checks its
  token or its Slack signature, and `[hooks]` keeps the pages off a
  public bind.
- **`lg serve` holds a task while it works (M5.5).** It holds the task
  `lg-runs` while a job or a tick runs, until its runs block. A hook
  waits on its job, so an open hook is covered too. It refreshes the task
  every minute with an `expire` of five minutes, and deletes it when the
  last piece of work ends. A crash then costs at most five minutes of
  compute. It holds no task on a host without `/.sprite/api.sock`.
  - The daemon ticks each second, and most ticks find nothing due. So a
    job or a tick holds the task only once it runs for a second. Quick
    work puts no task.
  - A lapsed lease also holds the task while the fence watch renews it
    (ADR `a-lapsed-lease-renews`).
  - `littleguy_core::sprite_hold` decides each step, and
    `formal/verus/src/sprite_hold.rs` proves that the task is held
    exactly while some work runs.
  - Billing follows the work. A heartbeat with no `max_steps` holds the
    Sprite until the model answers. Set `max_steps` to bound it.
- **A wake re-opens each connection.** Every pause drops the connections.
  The model client, the Slack client, the replicator and a control
  database must connect again on the first call after a wake. The model
  clients and the zerg ownership store send a broken call once more on a
  fresh connection (ADR `a-broken-call-sends-again`). A Slack post is not
  repeatable, and the replicator lives in autumn-web.
- **Timers still need a tick from outside.** No scheduler wakes a Sprite.
  A cron calls `POST /hooks/tick`, as ADR 0015 says.

## The control plane moves to zerg

On 2026-12-02 the owner chose a fleet control plane on an always-on Fly
Machine, in its own repository,
[wheelhorsedev/zerg](https://github.com/wheelhorsedev/zerg). Its ADR 0001 holds
the design: the web UI as the main way in, Slack optional, the private
network of the org only, the Sprite lifecycle, `fleet_wake_me`, the wake
sweep, a move drill and no standby on Sprites. It replaces the leader
and the standby of the fleet design.

littleguy keeps the parts that run inside `lg serve`:

- **An owner request hook (M5.6).** The pages of `lg serve` serve only on
  loopback (ADR 0015). zerg forwards each page through a hook that takes
  an owner `Request` with a bearer token. `POST /hooks/owner` takes
  `{"owner": "<name>", "request": <Request>}` and answers the `Response`
  as JSON. Its token comes from `hooks.owner_token_env`, apart from the
  tick token, because the hook acts as the owner and a tick only wakes the
  host. Without that variable the route answers 404. A `chat_stream`
  was refused here. ADR 0058 streams it as lines. The message id still makes a
  retry deliver once. A private Sprite URL takes the org token in
  `Authorization`, so each hook also takes its token in the
  `X-Lg-Hook-Token` header.
- **The next wake rides on each hook answer (M5.7).** A hook answer
  carries `X-Lg-Next-Wake`, the first unfired timer or schedule slot of the
  runtime in epoch milliseconds (`SqliteRuntime::next_wake_at`,
  autumn-harvest #2650). zerg keeps it, and ticks the Sprite then. Each
  wake of littleguy aims the one engine timer, so this covers the brief,
  the heartbeat and each follow-up.
- **A fleet wake arrives through a hook (M5.7).** `POST /hooks/wake` takes
  `{"owner", "wake", "untrusted_text"}` with the owner hook token. It
  books the note as a wake due now, keyed by the zerg wake id, so a retry
  books once. Then it ticks. The note stays in the store, and
  `list_plans` labels it untrusted, as ADR 0023 does for each wake text.
- **`fleet_wake_me` through the MCP client.** The local `wake_me` arms a
  timer in the runtime, and a paused Sprite fires no timer. On a fleet,
  an `[[mcp.server]]` entry names the zerg MCP server, with the effect
  `internal`, so an unattended tick may book a wake.
- **Slot ownership in zerg (M5.9).** The fleet claims its slots in zerg,
  ships the runtime under the epoch of the claim, and hands off for a
  move. [ADR 0053](0053-slot-ownership-in-zerg.md) holds the design.
- **The service, the task and the reconnects** of the decision above.
  The task shipped with M5.5. The reconnects of the clients of littleguy
  shipped with ADR `a-broken-call-sends-again`.

## Consequences

- F3 to F6 move to zerg as Z1 to Z5. F5 becomes a move drill there.
- ADR 0015, ADR 0016 and ADR 0017 keep their decisions. Each one names
  this ADR for the facts that it got wrong.
- The documentation does not say if the Sprites API or `sprite exec` wakes
  a Sprite. The spike woke one through the API, so that stays a
  measurement, not a promise.
- The 30 s window can change. Nothing in littleguy depends on its length
  once M5.5 holds a task.
