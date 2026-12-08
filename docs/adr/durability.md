# ADR: Durability, not a fleet

## Status

Accepted, 2026-12-08. Mark: "In light of how zerg has actually turned
out, we need to rework the fleet feature on littleguy. Zerg is the
control plane. I think we need to rename fleet to durability, and just
make that the replication." It replaces the part of
[ADR 0048](0048-an-agent-per-tenant-on-a-database-fleet.md) that serves
many owners from one `lg serve`. It renames the section and the feature of
[ADR 0017](0017-the-tenant-database-on-a-fleet.md),
[ADR 0048](0048-an-agent-per-tenant-on-a-database-fleet.md) and
[ADR 0053](0053-slot-ownership-in-zerg.md).

## Context

The first design put the fleet in littleguy. One always-on `lg serve`
served many owners, each in its own tenant, and a leader held the Slack
sockets open. F1 and F2 built the tenant database, its replica and the
host of many owners. F3 to F6, the front door for each owner, the leader,
the standby and the wake sweep, moved to zerg (ADR 0051).

zerg went another way. It runs one agent on each Sprite, and each Sprite
runs one `lg serve` for one owner. zerg holds the tenant index, the wake
book, the slot leases and the chat relay. A Sprite holds nothing of
anyone else, so code with no network runs there without a question to the
owner (zerg ADR `the-sprite-is-the-sandbox`, ADR 0064).

So the fleet of littleguy is two things, and zerg uses only one of them:

| Part | Who uses it |
|---|---|
| The tenant database and its runtime ship to a replica, and come back on a new disk | Every Sprite with the section |
| Slot claims in zerg, the epoch fence and `POST /hooks/handoff` | The move drill of zerg (zerg ADR 0004) |
| Many owners in one `lg serve`: `tenants`, a home and a socket for each owner, `lg --tenant` | Nobody. zerg never writes `tenants` |

The host of many owners never got a way in for its other owners. ADR 0048
says: "The chat channels of the environment serve the host owner only.
F3 adds the Slack front door for each owner." F3 moved to zerg. So only
the operator of the host reaches another owner, through `lg --tenant`.
The engine asks of ADR 0048 did not land either, so each owner still runs
its own job loop in one process. Every owner shares the user, the model
and the variables of the host, and a crash or an upgrade stops them all.

The word "fleet" now means the fleet of zerg everywhere else: the fleet
tools, `fleet_wake_me`, the fleet chat and the council on a fleet.

## Decision

- **The feature and the section are `durability`.** The cargo feature
  `fleet` becomes `durability`. The section `[fleet]` becomes
  `[durability]`, with the same keys less `tenants`.
  `[fleet.ownership]` becomes `[durability.ownership]`, and
  `[fleet.replica]` becomes `[durability.replica]`. The module
  `crates/littleguy/src/fleet.rs` becomes `durability.rs`.
- **An old `[fleet]` fails at start, and names the fix.** `lg serve`
  refuses a config with `[fleet]`: "[fleet] is now [durability], with
  the same keys less tenants. Rename the section." An alias would keep two names for one
  thing. A config that zerg writes changes in one zerg release.
- **One owner per `lg serve`.** `tenants`, the tenant configs, their
  homes, their sockets, `lg --tenant` and `LG_TENANT` go. `lg serve`
  serves the owner of its config.
- **The fence stays.** Without it, two Sprites ship to one replica during
  a move. The URL of the ownership store and the variable of its token
  belong to zerg, so they keep their names:
  `https://<zerg>/fleet/ownership` and `ZERG_FLEET_TOKEN`.
- **The files and the replica keep their names.** The root stays `fleet`
  beside the database, the tenant database stays `<root>/<owner>.db` and
  the runtime stays `<root>/<owner>.harvest.db`. The replica key stays
  `littleguy/tenants/<owner>`. The engine type stays `DatabaseFleet`,
  which is the name of autumn-web. So a Sprite restarts on its disk and
  restores from its replica with no move of a file. A rename of the files
  would buy a name and risk a lost replica.
- **The owner name is still a tenant name.** It names a file of the
  root, so the rule of `littleguy_core::tenant_name` and its proof stay.

```mermaid
flowchart LR
    Zerg[zerg: the fleet] -->|claim, renew, release| Own[durability.ownership]
    Zerg -->|POST /hooks/handoff| Serve
    Serve[lg serve: one owner] --> Tenant[(fleet/owner.db)]
    Serve --> Runtime[(fleet/owner.harvest.db)]
    Tenant -->|WAL, under the epoch| Replica[(littleguy/tenants/owner)]
    Runtime -->|WAL, under the epoch| Replica
```

## Options

| Option | For | Against |
|---|---|---|
| Rename, one owner (chosen) | The name says what the part does. A third of the code goes. No data moves | An old config fails until zerg writes the new name |
| Rename, keep many owners | Nothing is lost | Keeps a host that nobody can reach, and a second control plane beside zerg |
| Keep `[fleet]` as an alias | Old configs run | Two names for one section in the schema and the docs |
| Rename the files and keys too | One word everywhere | Each Sprite moves its files, and an old replica needs a map back |

## Consequences

- A config with `[fleet]` fails `lg serve` at start. zerg writes
  `[durability]` once the schema of its `lg` release has it.
- A host that served many owners serves its host owner only. Each other
  owner moves to its own `lg serve`, with its own config and port. The
  files of that owner stay in `tenants/<owner>/` and in the root, so it
  points its database there.
- AletheiaDB stays out of durability for now, as ADR 0047 says.
  `autumn-plugin-aletheiadb` 0.4 has `AletheiaDbEngine` for the same
  `DatabaseFleet`, which ships a directory as snapshot generations. A
  later entry wires it in. ADR `aletheiadb-memory-is-durable` does
  (amended 2026-12-08).
