# ADR: A lapsed lease renews

## Status

Accepted. It amends a consequence of ADR 0053.

## Context

`lg serve` on a Sprite holds the slot of its tenant in zerg (ADR 0053).
A local lease guards the epoch that the tenant opened under. The lease
runs for two thirds of `lease_secs` after each renewal that lands.

A Sprite sleeps when nothing calls it (ADR 0051 of zerg). Its monotonic
clock runs on through the pause, and the pause drops each connection. So
a Sprite that sleeps for longer than its local lease wakes with the lease
over. Its first call to zerg often fails on a dead connection, and the
next renewal is a third of the lease away.

ADR 0053 predicted this, and nothing measured it then. A Sprite in use
now shows it: the fence watch saw no live epoch on the wake and raised
the fence. `lg serve` stopped, while its renewal to zerg was still on the
way, and zerg granted it four seconds later. The request that woke the
Sprite found no agent. Each later wake did the same.

The autumn-web fleet also closes the tenant at the lapse. It expects a
later open to take the database again. `lg serve` holds the tenant open
for its whole run, so nothing opened it again.

## Decision

A local lease that ran out is a lapse, not a loss. The fence watch reads
two epochs of the slot: the live one, while the local lease runs, and the
held one, which the host keeps until zerg refuses a renewal. The kernel
`watch_slot` in `littleguy-core` decides:

| live | held | verdict |
|---|---|---|
| the opened epoch | any | serve |
| none | the opened epoch | lapsed: renew now |
| another epoch | any | lost: fence |
| none | none or another epoch | lost: fence |

On a lapse, the watch calls the renewal itself at each poll (5 s), until
zerg answers. A renewal that lands brings the live epoch back. The watch
then opens the tenant again, when the fleet closed it, and takes a new
lease on it. A renewal that zerg refuses drops the held epoch, and the
fence rises as before. A move in zerg still fences the host: the new
host claims a newer epoch, and the renewal of the old host fails.

`formal/verus/src/slot_watch.rs` proves that the host serves only under
the opened epoch, and that a dropped claim or another epoch always
fences.

## Options

- **Fence and restart, as before.** The restart claims the same epoch.
  But each wake of a sleeping Sprite kills the agent, and the request that
  woke it fails. The close can then sleep with the Sprite.
- **A longer lease.** autumn-web caps the lease at an hour. A Sprite can
  sleep for longer.
- **Renew on the lapse (chosen).** zerg decides, as it always does. The
  host serves on only under an epoch that zerg still grants it.

## Consequences

- A Sprite that wakes from a pause serves the request that woke it.
- While zerg cannot be reached, a lapsed host serves on, and its tenant
  does not ship. The writes ship once the tenant opens again. A move in
  zerg in that time fences the host at its first renewal.
- The memory stays open through a lapse. Its fleet reads the same claim
  but runs no ownership loop, so nothing closes it. Its generations do not
  ship while the live epoch is missing, and ship again after the renewal.
  A test writes to the memory and the tenant after a lapse, and restores
  both on a new volume.
- The watch holds the tenant open, so the close ends the watch first.
- A lapse holds the Sprite running while the watch renews (M5.5). A
  measured wake showed why: the first renewal failed on a dead
  connection, and the Sprite paused again before the poll five seconds
  later. Each later wake did the same, until the slot was lost. The hold
  counts only the time that the host is awake, and lets go after two
  minutes. A zerg that does not answer then lets the Sprite pause, and
  each wake gets a hold of its own. A gap of more than a minute between
  two polls marks a pause. `formal/verus/src/sprite_hold.rs` proves the
  cap.
