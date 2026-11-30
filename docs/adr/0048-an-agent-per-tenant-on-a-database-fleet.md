# ADR 0048: An agent per tenant on a database fleet

## Status

Accepted, 2026-11-30. It changes ADR 0017.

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

- `HarvestPlugin::agent` takes one `AgentHarness` for the app. Each tenant
  driver runs that one harness. littleguy builds a harness per owner: its
  model, its tools, its stores, its profile.
- The plugin builds its registry at boot. `lg reload` (ADR 0018) builds a
  new harness and registers it on the runtime. The plugin has no call that
  does that.
- The daemon answers a chat in the call that sends it: it drives the run
  until the run blocks, then reads the answer. `HarvestSqlite` has no call
  that waits for the end of one op.

The fleet also fixes the replica key of a tenant to
`<base>/fleet/tenant/<owner>`. F1 used `littleguy/tenants/<owner>`. No
setting changes that key.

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
  first, then the fleet. The close ships the last frames.
- **An F1 file opens as it is.** The fleet records its identity at the
  first open. The stores keep their tables. Nothing migrates.
- **The replica moves to `littleguy/fleet/tenant/<owner>`.** A new volume
  with `restore_missing` restores from that key first. When it has no
  replica, the F1 key `littleguy/tenants/<owner>` is the fallback. So an
  F1 replica still restores. The first open after it ships to the new key.
- **The runtime moves into the fleet.** The runtime of each owner is
  `<root>/<owner>.harvest.db`, the file name that
  `HarvestPlugin::sqlite_per_tenant` uses. The first F2 start of the host
  owner moves `lg.db` there. It takes the runtime lock first, so a
  running daemon stops the move. The other files of an owner stay in its
  home folder: the folder of `lg.db` for the host owner, and
  `tenants/<owner>/` beside it for each other owner.
- **A daemon per tenant.** Each owner gets its own daemon, its own job
  loop, its own house keys and its own socket. A tenant socket is
  `tenants/<owner>.sock` beside the host socket. `lg --tenant <owner>`
  talks to it.
- **One app for the pages.** `lg ui` on a socket gives a sign-in link of
  that owner. The session then holds that owner, and each page asks the
  daemon of that owner. `/hooks/tick` ticks every daemon.
- **A tenant config keeps to its tenant.** It cannot have `[fleet]`,
  `[hooks]`, `[ui]` or `[san_mateo]`: each one binds a host part. Its
  daemon runs with the `[fleet]` of the host, so its memory stays in its
  tenant database. The chat channels of the environment serve the host
  owner only. F3 adds the Slack front door for each owner.
- **A tenant name is proved.** `littleguy_core::tenant_name` accepts 1 to
  128 bytes of `a`-`z`, `0`-`9`, `-` and `_`, not starting with `-` or
  `_`. `formal/verus/src/tenant_name.rs` proves that a name holds no `/`
  and no `.`. So each file of a tenant stays in its folder, and the
  database of one owner is never the runtime of another.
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
    Fleet -->|WAL| Replica[(littleguy/fleet/tenant/owner)]
    Legacy[(littleguy/tenants/owner)] -.->|fallback restore| TenantA
```

## Engine asks

- autumn-harvest-plugin: a harness per tenant, built when the fleet opens
  the tenant, and a call to swap it.
- autumn-harvest-plugin: a call on `HarvestSqlite` that sends an op and
  waits until the run blocks, as `autumn_harvest_agent::sqlite::drive`
  does.
- autumn-web: a setting for the replica key of a fleet database, so an
  app keeps the layout that it shipped before.

## Consequences

- One `lg serve` serves many owners. Each owner has its own files, its own
  runtime lock and its own socket.
- The runtime file does not ship yet (autumn-harvest #2649). A lost volume
  keeps the memory, the episodes and the approvals of each owner, and
  loses the runs.
- An F1 bucket keeps its old keys. A purge of them is the job of the
  operator, after the new key holds a replica.
- Every owner on a host uses the model of `lg serve`. The key of the model
  comes from the house keys of the owner first, then the environment.
- The `fleet` feature now uses the `sqlite` backend of autumn-web, not
  `postgres`.
