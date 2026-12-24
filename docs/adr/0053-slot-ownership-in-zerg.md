# ADR 0053: Slot ownership in zerg

## Status

Accepted, 2026-12-03. It builds M5.9. It changes ADR 0048 and ADR 0051.
zerg ADR 0004 holds the side of the control plane. Amended 2026-12-08:
`[fleet.ownership]` is `[durability.ownership]`
([ADR durability](durability.md)). The zerg URL and `ZERG_FLEET_TOKEN`
keep their names.

## Context

F2 (ADR 0048) runs each owner in a tenant of the autumn-web
`DatabaseFleet`. The README said: "Serve an owner from one host only:
nothing fences a second host yet." It also said that the runtime file does
not ship.

zerg (ADR 0051) moves a tenant from one Sprite to another. A move is safe
only when two facts hold:

- The old Sprite stops writing before the new one starts.
- The new Sprite gets every write of the old one, the runtime included.

autumn-web 0.11 has the parts. `FleetOwnership` claims ranges of slots in
a `SlotOwnershipStore` and renews a lease. Each claim gets an epoch. Each
replicator ships under its epoch, and stops when the replica holds a
newer one. The stores of autumn-web are SQL tables. A Sprite shares no
database with another host, so neither one fits.

## Decision

- **zerg is the ownership store.** `ZergOwnership` implements
  `SlotOwnershipStore` with one `POST` of JSON per call to
  `[fleet.ownership] url`. The fleet token of the Sprite goes in
  `Authorization`. zerg answers with the decision of the autumn-web
  `OwnershipTable`. zerg serves a Sprite only while its tenant points at
  it, so a Sprite that a move left behind can claim and renew nothing.
- **The fleet claims every slot before the first open.** `SlotRange::ALL`,
  with the host id `[fleet.ownership] host`, the Sprite name. When another
  host holds the slots, `lg serve` fails to start. The lease is
  `lease_secs`, 3 to 3600, by default one hour. The fleet renews it well
  inside the lease.
- **The runtime ships.** The daemon opens `<owner>.harvest.db` with its
  checkpoint off (`SqliteRuntime::open_replicated`). A `Replicator` of
  autumn-web ships it under `<tenant key>/harvest`, the layout of
  `HarvestPlugin::sqlite_per_tenant`, at the epoch of the claim. The
  replicator is the one checkpointer of the file.
- **A runtime that comes back is checked.** The runtime records the newest
  epoch that it opened under (`SqliteRuntime::raise_fleet_epoch`). Before
  the daemon opens it, the fleet compares that stamp with the epochs at the
  replica. A replica with a newer epoch of another host means that the
  file is stale: it comes back from the replica in full. A newer epoch
  than the claim fails the start. The autumn-web fleet checks each tenant
  file the same way (`check_epoch_stamp`).
- **A fenced host stops.** A watch reads the epoch of each tenant every
  5 s. When the fleet loses a slot, or a replicator meets a newer epoch,
  the fence rises. `lg serve` then stops itself with `SIGTERM`, and exits
  with an error. Its next start claims again, and fails while another host
  holds the slots.
- **A move hands off.** `POST /hooks/handoff` takes `{"owner"}` with the
  owner hook token. It writes the marker `<db>.handed-off`, then stops
  `lg serve`. The close ships the last frames of each tenant and runtime,
  then releases the slots. It releases only when nothing that committed is
  left unshipped. So zerg reads the release as the proof of the last ship.
  It then points the tenant at the new Sprite.
- **A home that handed off does not serve again.** A start refuses while
  the marker exists. A service manager can restart `lg serve` between the
  release and the claim of the new host. Without the marker, that restart
  could claim the slots back. An operator removes the marker to move the
  tenant back.

```mermaid
sequenceDiagram
    participant Z as zerg
    participant A as lg serve (old Sprite)
    participant R as replica
    participant B as lg serve (new Sprite)
    Z->>A: POST /hooks/handoff
    A->>A: write <db>.handed-off, stop
    A->>R: last frames of each tenant and runtime
    A->>Z: release (epoch n)
    Z->>Z: point the tenant at B
    B->>Z: claim
    Z-->>B: granted (epoch n+1)
    B->>R: restore what is missing or stale
    B->>R: ship under epoch n+1
```

## Consequences

- A move loses no committed write that shipped. A write that did not ship
  keeps the release back. zerg then waits, and an operator can force the
  move, as zerg ADR 0004 says.
- A runtime ship that fails at close does not keep the release back. The
  tenant files decide the release, because the autumn-web fleet reports
  their unshipped writes. The runtime is the history of the engine. Its
  last frames ship in the same close, before the release.
- The autumn-web fleet releases only when it gets the volume lock alone,
  and it tries once. A child that `lg serve` forks at that moment holds a
  copy of the lock file until it execs, so the try fails. The close then
  waits up to two seconds for the lock and releases the slots itself
  (issue #366). A new `lg serve` on the volume holds the lock for longer,
  so it keeps the slots. A fleet with unshipped writes keeps its own lock,
  so its slots stay too.
- A Sprite in a warm pause keeps its monotonic clock. When it wakes, its
  local lease can look lapsed. ADR `a-lapsed-lease-renews` changes what
  happens then: the host renews at once and serves on. Only a renewal
  that zerg refuses raises the fence.
- The marker needs a hand to move a tenant back. zerg can remove it
  through `sprite exec` in Z4.
- A config of `[fleet.ownership]` with no fleet token in its variable
  fails the start. The token is a house key name, so
  `lg keys set ZERG_FLEET_TOKEN` seals it.
