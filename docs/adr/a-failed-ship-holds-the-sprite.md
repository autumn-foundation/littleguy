# ADR: A failed ship holds the Sprite

## Status

Accepted. It extends the ADRs `a-lapsed-lease-renews` and
`background-work-holds-the-sprite` to the retry of a ship.

## Context

`lg serve` ships the runtime, the tenant and the memory to the replica.
A ship that fails tries again some seconds later.

An idle Sprite wakes for a moment only, such as for a health check. The
telemetry of the fleet on 2026-12-31 shows what that does. On the agent
`harvest`, a ship of the runtime failed on about every second wake, at the
second of the wake. That fits a ship that froze with one pause and failed
at the next wake, and a Sprite that paused before the retry landed. 260 KB of the runtime waited for 144 minutes. The
longest wait was four hours, on the agent `prompt`. A Sprite that is lost
in that time loses those writes.

A ship held the Sprite only once it ran for a second, and nothing held it
between a failure and the retry.

## Decision

A ship that failed holds the Sprite at once, until a ship works. The
runtime shipper knows each result itself. autumn-web ships the tenant and
the memory, so a watch reads its health indicator each second.

Under the hold, the runtime shipper retries after five seconds at most,
also when the interval of the replica is longer.

The hold uses the cap of `lapse_holds`: two minutes of awake time. A
replica that is down then lets the Sprite pause, and the next wake holds
again. The Verus proof of that kernel covers the cap.

**A write that waits holds too** (2027-01-01). A ship can hang through
several short wakes and count as no failure. On `harvest`, 12 KB of the
tenant then waited for 110 minutes, with the decision above in place. So the
watch also holds while bytes wait and the last complete ship is over a
minute ago. The same cap applies. An idle file has no bytes that wait, so it
holds nothing. The ships of a memory count no bytes, so there only a failure
holds.

## Consequences

- One failed ship costs some seconds of awake time, not a gap of hours.
- An outage of the replica costs up to two minutes of awake time for each
  wake.
- A ship that freezes with a pause still fails once at the next wake, and
  logs its warning. The retry then lands.
- A Sprite that is quiet after its last ship holds nothing.
