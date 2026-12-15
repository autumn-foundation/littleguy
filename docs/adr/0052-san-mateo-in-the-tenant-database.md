# ADR 0052: San Mateo in the tenant database

## Status

Accepted, 2026-12-03.
Amended 2026-12-15: the section `[fleet]` is `[durability]`
([ADR durability](durability.md)). The text below keeps the old name.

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

These are the options:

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
  file in the tenant, and renames the file then. This check only reads the
  old file.
- **An old file that the daemon does not use.** When the tenant holds
  rows, a file with other rows stays, and the daemon logs a warning. When
  the tenant is empty, a file that does not read stops the start, and
  keeps its name. When the tenant holds rows, such a file stays, and the
  start goes on. A symbolic link stops the start, because the move writes
  to the file that it names.
- **The seal stays.** The copy moves the sealed values as they are. Each
  token, refresh token, client secret, code verifier and record stays
  sealed. The other columns, such as the client id and the end user, are
  plain, as before. Only the ring of `LG_SAN_MATEO_KEY` opens a secret.
- **A failed start stops San Mateo.** When a later step of a start fails,
  the daemon stops San Mateo before the fleet closes. So no refresh writes
  to the tenant after its last ship.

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
  and start without `[fleet]`. A connection that the owner makes after the
  move stays in the tenant only. A provider that rotates its refresh
  tokens can refuse the old token of a connection that the tenant
  refreshed. The owner then runs `lg connect` for that connection.
- `san-mateo.db.imported` keeps the sealed tokens of the move, also of a
  connection that the owner deletes later. The owner deletes the file when
  the fleet works.
- Each owner of a host uses the same key ring and the same San Mateo
  environment. A seal does not name the owner. So a person who can write
  to the replica, but has no key, can copy the segments of one tenant to
  another. That person can already change the memory of a tenant. Keep
  write access to the replica as tight as the key.
- San Mateo now shares the tenant with other writers. A write waits up to
  5 s for the lock. A refresh whose write fails after the provider rotated
  the token loses that token. The owner then runs `lg connect` again.

## Amendment, 2026-12-07: the published store takes a factory

San Mateo 2026-12 (`san-mateo-sqlite` 0.3.0) adds
`SqliteStore::with_connector`. It gets a connection from a factory of the
app for each operation, and sets `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` on it.
So the copy of the store is gone. `SanMateoStore` wraps the published
store, and keeps the move of `san-mateo.db`:

- On a fleet, the factory is `connect_shared`, as before.
- Without a fleet, the factory opens `san-mateo.db`. Its connections do
  not checkpoint on close either, so the automatic checkpoint of SQLite
  folds the WAL in. A copy of the file takes its `-wal` file too.
- The factory attaches the SQL profile, so `/sql` shows each statement of
  the store. The profile no longer names the call site of an operation.
- The move copies the four new tables too: API keys, environment states,
  grants and grant calls.
- The new store runs the new migrations at start (`migrate`).
