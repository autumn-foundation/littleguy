# ADR: The AletheiaDB memory is durable

## Status

Accepted, 2026-12-08. Mark: "now do the aletheiadb durability PR". It
amends [ADR 0047](0047-memory-on-aletheiadb.md), whose memory "is not on
a fleet yet", and [ADR `durability`](durability.md), which kept AletheiaDB
out for now.

## Context

`[durability]` ships the tenant database and the runtime of the owner to
a replica (ADR `durability`). It ships SQLite files only. The memory on
AletheiaDB is a directory, `memory.aletheia/` beside `lg.db` (ADR 0047).
So `lg serve` refused `memory.backend = "aletheia"` with `[durability]`,
and a durable owner kept the memory in its tenant database, without the
recall by meaning, the graph and the as-of search.

zerg now writes `[durability]` for every agent (zerg ADR
`agents-replicate-to-the-zerg-bucket`). So every agent of zerg lost the
AletheiaDB memory.

`autumn-plugin-aletheiadb` 0.4.1 has `AletheiaDbEngine`, feature `fleet`:
the AletheiaDB engine of the autumn-web `DatabaseFleet`. A database is a
directory: `data/` is the AletheiaDB data directory, `identity` holds the
key name and the epoch, and `snapshot.backup` with `snapshot.lsn` holds
the last backup. The fleet core ships a generation of the backup every
`every` and at close, and a missing database comes back from its newest
generation before it opens.

## Decision

- **The memory directory lives on a second fleet.** With `[durability]`,
  `<root>/memory/<owner>.aletheia/` is a `DatabaseFleet` of
  `AletheiaDbEngine`, beside the SQLite tenant fleet in `<root>`. Its
  `data/` is the directory that `memory.aletheia/` was. `AletheiaStores`
  runs on the `AletheiaDb` that the fleet opens. The fleet holds the lock
  of the directory, so the store takes none of its own.
- **It ships as generations, under the tenant.** The fleet has its own
  `FleetReplication` on the destination of the tenant. A generation
  ships every `rpo_secs` when the memory changed, and at close. Its key
  is `<prefix>/tenants/<owner>/memory/`, beside the runtime under
  `harvest/`. So every file of an owner sits under one key, and the
  prefix of a zerg agent holds the whole agent.
- **It shares the claim and the fence.** The memory fleet installs the
  slot ownership of the tenant fleet. One claim in zerg covers both, and
  each generation carries the epoch of the claim. A newer epoch in the
  replica stops the ship, and the watch on the tenant fences the host.
- **A new disk restores it.** With `restore_missing`, the fleet brings a
  missing directory back from its newest generation before it opens.
- **The first start moves `memory.aletheia/`.** A home that ran the
  memory on AletheiaDB before `[durability]` has the directory beside
  `lg.db`. When the fleet has no directory for the owner yet, the first
  start moves it into `data/`. A move of dimensions in flight settles
  first.
- **AletheiaDB is the default with durability too.** With no `backend`,
  a build with `aletheia` takes AletheiaDB, with or without
  `[durability]`. A durable owner kept its memory rows in the tenant
  database. So the first AletheiaDB start of a durable owner imports the
  rows of the tenant database, as a start without durability imports
  `memory.db`. The rows stay there, so `backend = "sqlite"` goes back to
  the memory as it was.
- **A move to new dimensions works in the fleet directory.** The open
  finds other dimensions, closes the database, moves `data/` to the new
  length, and opens it again. The move forgets the last backup, so the
  next ship holds the new vectors.
- **The refusal goes.** `memory.backend = "aletheia"` with `[durability]`
  starts.

```mermaid
flowchart LR
    subgraph Root["&lt;root&gt;"]
        Tenant["mark.db, mark.harvest.db"]
        subgraph Memory["memory/mark.aletheia"]
            Data["data/"]
            Snap["snapshot.backup, identity"]
        end
    end
    Tenant -->|WAL| Replica[(prefix/tenants/mark/)]
    Data -->|backup every rpo_secs| Snap
    Snap -->|generation| MemoryReplica[(prefix/tenants/mark/memory/)]
```

## Options

| Option | For | Against |
|---|---|---|
| A second fleet of `AletheiaDbEngine` (chosen) | The plugin and the fleet core do the ship, the restore and the fence. One claim covers both fleets | A backup of the whole directory ships at each change, not a log |
| Keep the memory in the tenant database with durability | Nothing to build | No recall by meaning, no graph, no as-of search on any zerg agent |
| Ship `memory.aletheia/` as a tar with a timer | No second fleet | A new layout, epoch, fence and restore to build and prove again |

## Consequences

- A lost Sprite loses at most `rpo_secs` of memory writes, as it does for
  the tenant. The default is 30 seconds.
- A generation is a whole backup of the memory. An idle memory ships
  nothing: the backup keeps its bytes when the WAL position stays. Since
  ADR [`an-idle-memory-takes-no-backup`](an-idle-memory-takes-no-backup.md),
  it takes no new backup either. The fleet keeps the two newest generations.
- The replica of a durable owner grows by the backup of its memory.
- A move of the memory to new dimensions ships one whole generation.
- An owner that sets `backend = "sqlite"` keeps the memory in the tenant
  database, as before.
