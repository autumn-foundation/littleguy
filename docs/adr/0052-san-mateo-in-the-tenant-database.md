# ADR 0052: San Mateo in the tenant database

## Status

Accepted, 2026-12-03.

## Context

On a fleet, the memory, the approvals and the overlays live in the tenant
database `<owner>.db` (ADR 0017). The OAuth connections stay in
`san-mateo.db`. A lost volume loses them, and the owner must run
`lg connect` again.

The replicator of the fleet is the one checkpointer of the tenant file.
Each other connection runs with `wal_autocheckpoint = 0`, and its close
does not checkpoint. `san-mateo-sqlite` 0.2.0 keeps one connection open for
its whole life, with the default checkpoint. It has no connection factory
(san-mateo #10). No setting of the published store can turn the checkpoint
off.

We looked at these options:

| Option | Result |
|---|---|
| Wait for san-mateo #10 | Rejected. A missing engine piece gets a workaround here first. |
| Open the published store again for each call | Rejected. Its connection checkpoints. |
| Turn off the checkpoint at compile time | Rejected. `lg.db` then has no checkpoint. |
| An auto extension that sets the pragma | Rejected. It needs `unsafe`. |
| A copy of the store that takes its connection per call | Accepted. |

## Decision

- **A copy of the store.** `littleguy_stores::san_mateo` holds the SQL of
  `san-mateo-sqlite` 0.2.0. Only the source of the connection changes. It
  uses `MIGRATIONS` of the published crate, so the schema stays the same.
  The conformance suite of San Mateo tests the copy.
- **A connection per call on a fleet.** `SanMateoStore::open_shared` opens
  the tenant file for each call with `connect_shared`. The checkpoint is
  off, and the foreign keys are on. Without a fleet, `SanMateoStore::open`
  holds one connection to `san-mateo.db`, as before.
- **The first start moves `san-mateo.db`.** When the tenant holds no San
  Mateo row, the daemon copies six tables in one transaction:
  integrations, connections, connect sessions, OAuth sessions, records and
  sync states. The leases of the old process and the migration log stay
  behind. The old file then takes the name `san-mateo.db.imported`. The
  move runs before San Mateo starts, so no write comes between the copy
  and the rename.
- **A crash after the copy.** The next start finds each row of the old
  file in the tenant, and renames the file then. A file with other rows
  stays, and the daemon logs a warning. A file that does not read stops
  the start, and keeps its name.
- **The seal stays.** The copy moves the sealed values as they are. The
  tenant file and its replica hold only ciphertext. Only the ring of
  `LG_SAN_MATEO_KEY` opens a token.

```mermaid
flowchart LR
    Old[(san-mateo.db)] -->|first start: one transaction| Tenant[(fleet/owner.db)]
    Store[SanMateoStore: a connection per call] --> Tenant
    Replicator[fleet replicator: the one checkpointer] -->|WAL segments| Replica[(replica)]
    Tenant --- Replicator
```

## Consequences

- A restored tenant keeps its OAuth connections. The owner does not run
  `lg connect` again.
- The copy can drift from upstream. A test lists the `sm_` tables of the
  schema, and fails when San Mateo adds one. When san-mateo #10 ships,
  delete the copy and use the published store.
- A call opens a connection. San Mateo makes few calls, so the cost is
  small.
- The owner can go back. Rename `san-mateo.db.imported` to `san-mateo.db`
  and start without `[fleet]`. A connection made after the move stays in
  the tenant only.
