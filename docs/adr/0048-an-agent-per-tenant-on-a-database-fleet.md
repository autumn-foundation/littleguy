# ADR 0048: An agent per tenant on a database fleet

## Status

Accepted, 2026-11-30. It changes ADR 0017. Superseded in part
2026-12-08 by [ADR durability](durability.md): one `lg serve` serves one
owner. `tenants`, the tenant homes and sockets and `lg --tenant` are gone.
The tenant database, the runtime move and the F1 keys stay.
Amended 2026-12-15: the section `[fleet]` is `[durability]`. The text
below keeps the old name.

## Context

F1 (ADR 0017) keeps the stores of one owner in `<root>/<owner>.db`. A
replicator of one file ships its WAL to `littleguy/tenants/<owner>`. F2
must run many owners on one host, each in its own tenant, from one
`lg serve`.

autumn-web 0.11 and autumn-harvest 0.11 are on crates.io. With them, the
`sqlite` feature of autumn-web builds with autumn-harvest-plugin, if the
plugin also has its `sqlite` feature. So the `DatabaseFleet` of autumn-web
is now usable.

The design doc "littleguy on a fleet: design" wants the plugin driver of
each tenant to replace the job loop. Three engine facts stop that now:

- The plugin refuses `HarvestPlugin::agent` together with
  `sqlite_per_tenant` (autumn-harvest #2466). Each tenant driver shares one
  plugin state, and the agent keys its data by agent id only. littleguy
  also builds a harness per owner: its model, its tools, its stores and its
  profile.
- The plugin builds its registry at boot. `lg reload` (ADR 0018) builds a
  new harness and registers it on the runtime. The plugin has no call that
  does that.
- The daemon answers a chat in the call that sends it. It drives the run
  until the run blocks, then reads the answer. `HarvestSqlite` has no call
  that waits for the end of one op.

The fleet names the replica of a tenant `<base>/fleet/tenant/<owner>`, and
no setting changes that. But `FleetReplication` takes any
`ReplicaDestination`, so a destination can map the key.

## Decision

- **One fleet, many owners.** `[fleet] tenants` names the config file of
  each other owner. A relative path starts at the folder of the host
  config. The host owner and each tenant owner get a tenant. Two tenants
  cannot have the same owner.
- **`DatabaseFleet` replaces the single-file replicator.** The fleet runs
  in tenant mode with the path `{tenant}.db`, so the file stays
  `<root>/<owner>.db`. The fleet replication is the one checkpointer of
  each file, as in F1. littleguy holds a lease on each tenant, so the
  fleet never closes one while its daemon runs. A stop closes the daemons
  first, then the fleet. The close ships the last frames. A ship that fails
  at close gets more tries for 30 s.
- **An F1 file opens as it is.** The fleet records its identity at the
  first open. The stores keep their tables. Nothing migrates.
- **The replica keeps its F1 key.** `F1Keys` wraps the destination. It
  maps `littleguy/fleet/tenant/<owner>/` to `littleguy/tenants/<owner>/`,
  and maps each listed key back. So an F1 replica restores, and the fleet
  ships on under the same key.
- **The runtime moves into the fleet.** The runtime of each owner is
  `<root>/<owner>.harvest.db`, the file name that
  `HarvestPlugin::sqlite_per_tenant` uses. The first F2 start of the host
  owner moves `lg.db` there. The move takes the runtime lock first, so a
  running daemon stops it. A `lg.db.moved` file then names the new place,
  and a daemon without the fleet refuses to start on that home.
- **A home per owner, with a lock.** The other files of an owner stay in
  its home folder. For the host owner, that is the folder of `lg.db`. For
  each other owner, it is `tenants/<owner>/` beside it. `lg serve` takes
  the lock of each home before it opens the fleet. It is the lock file of a
  runtime in `lg.db`, so no other daemon opens the home at the same time.
  The fleet root cannot be the home folder of the host.
- **A daemon per tenant.** Each owner gets its own daemon, its own job
  loop, its own house keys and its own socket. A tenant socket is
  `tenants/<owner>.sock` beside the host socket. `lg --tenant <owner>`
  talks to it, and `lg --tenant <owner> keys` seals the keys of that owner.
- **One app for the pages.** `lg ui` on a socket gives a sign-in link of
  that owner. The session then holds that owner, and each page asks the
  daemon of that owner. `/hooks/tick` ticks every daemon.
- **A tenant config keeps to its tenant.** It cannot have `[fleet]`,
  `[hooks]`, `[ui]` or `[san_mateo]`, because each one binds a host part.
  Its daemon runs with the `[fleet]` of the host, so its memory stays in
  its tenant database. It reads its own sealed keys, and from the host
  environment only the keys of the models and of web search. The chat
  channels of the environment serve the host owner only. F3 adds the Slack
  front door for each owner.
- **The host operator writes each tenant config.** A tenant config can
  run code and MCP servers as the user of `lg serve`, as the host config
  can. So it is as trusted as the host config.
- **A tenant name is proved.** `littleguy_core::tenant_name` accepts 1 to
  128 bytes of `a`-`z`, `0`-`9`, `-` and `_`, not starting with `-` or
  `_`. `formal/verus/src/tenant_name.rs` proves that a name holds no `/`
  and no `.`. So each file of a tenant stays in its folder. The database of
  one owner is never the runtime of an owner.
- **The job loop stays, for now.** It retires when the engine has a
  harness per tenant, a way to swap it, and a call that waits for an op.
  These are the engine asks below.

```mermaid
flowchart LR
    Serve[lg serve] --> Pages[autumn-web app: pages and hooks]
    Serve --> Fleet[DatabaseFleet, tenant mode]
    Pages -->|session owner| DaemonA[daemon of mark]
    Pages -->|session owner| DaemonB[daemon of ana]
    DaemonA --> RuntimeA[(fleet/mark.harvest.db)]
    DaemonA --> TenantA[(fleet/mark.db)]
    DaemonB --> RuntimeB[(fleet/ana.harvest.db)]
    DaemonB --> TenantB[(fleet/ana.db)]
    Fleet -->|WAL, through F1Keys| Replica[(littleguy/tenants/owner)]
```

## Engine asks

- autumn-harvest-plugin: the durable agent with `sqlite_per_tenant`, with
  a harness per tenant, built when the fleet opens the tenant, and a call
  to swap it.
- autumn-harvest-plugin: a call on `HarvestSqlite` that sends an op and
  waits until the run blocks, as `autumn_harvest_agent::sqlite::drive`
  does.
- autumn-web: a setting for the replica key of a fleet database, so an
  app keeps the layout that it shipped before without its own
  destination (autumn-foundation/autumn#3831).

## Consequences

- One `lg serve` serves many owners. Each owner has its own files, its own
  locks and its own socket.
- The runtime file does not ship yet. A lost volume keeps the memory, the
  episodes, the approvals, the refine overlays and, from ADR 0052, the
  OAuth connections of each owner, and loses the runs (ADR 0017, amended
  2026-11-30). The engine
  has the parts to ship it: `SqliteRuntime::open_replicated` and the
  plugin layout `tenant_harvest_replica_root`. F5 ships it with the
  fencing of autumn-harvest #2649.
- AletheiaDB stays off the fleet. The fleet ships SQLite files, so
  `memory.backend = "aletheia"` with a `[fleet]` still fails `lg serve` at
  start. A later step moves the directory with `AletheiaDbFleetPlugin`.
- Every owner on a host uses the model of `lg serve`. The key of the model
  comes from the house keys of the owner first, then the environment.
- The `fleet` feature now uses the `sqlite` backend of autumn-web, not
  `postgres`.
