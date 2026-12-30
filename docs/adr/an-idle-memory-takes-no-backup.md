# ADR: An idle memory takes no backup

## Status

Accepted, 2026-12-29. A Bolt performance run measured a durable daemon. It
amends [ADR `aletheiadb-memory-is-durable`](aletheiadb-memory-is-durable.md).

## Context

With `[durability]`, the memory ships as a whole backup. The fleet of
autumn-web asks the engine for a snapshot every `rpo_secs`, 30 seconds by
default, while the memory is open. An unchanged snapshot must have the same
bytes, and then the fleet ships nothing.

`AletheiaDbEngine` keeps that promise late. It takes a new backup of the
whole memory, compares the position of the log with the one of the last
backup, and deletes the new backup when they are the same. So a daemon that
does nothing encodes, compresses and writes its whole memory 2,880 times a
day. Each agent of zerg is such a daemon.

Callgrind counted one idle minute, with two ships in it, after a number of
messages:

| Messages | Whole daemon | The two backups |
|---|---|---|
| 45 | 32,623,002 | 16,577,938 (51%) |
| 200 | 75,203,750 | 54,057,163 (72%) |
| 600 | 180,092,724 | 145,838,457 (81%) |

`strace` counted two syncs for each ship, and a write of the whole backup.

## Decision

The memory fleet runs on `MemoryEngine`, a wrapper of `AletheiaDbEngine`
in `durability/memory/engine.rs`. Its `snapshot` reads the position of the
log first. When the kept backup has that position, the wrapper copies the
kept files. Else it gives the call to the engine, as before. Each other
call goes to the engine.

`littleguy_core::memory_ship::reuses` decides. The Verus proof in
`formal/verus/src/memory_ship.rs` shows that a reused backup holds each
write that the log holds.

The comparison is the one that the engine makes, with the same two
numbers. It comes before the backup and not after it.

- A commit takes its position when it goes into the log. So a write that
  is on its way moves the position, and the next backup is a new one.
- A commit that failed halfway took its position too. The engine then
  refuses the backup, and the ship reports the error, as before.
- A move to new dimensions forgets the kept position (`forget_backup`), so
  the next ship takes a new backup.

## Alternatives

| Option | For | Against |
|---|---|---|
| **Check before the backup, in a wrapper here** | The idle cost goes. The files, the replica and the RPO stay the same | The wrapper names the three files of a snapshot |
| Fix `refresh_snapshot` in the plugin | The right place, with no wrapper | The plugin is a published crate. The wrapper goes when it ships the check |
| A longer `rpo_secs` | One setting | A crash loses more, and an idle memory still pays |
| Ship the log of the memory, not a backup (`ShipMode::Log`) | A busy memory pays only for its writes too | The plugin has no such mode |

## Consequences

- An idle minute costs 16,258,654 instructions after 45 messages (-50%),
  21,240,080 after 200 (-72%) and 34,113,940 after 600 (-81%). An idle ship
  writes no backup and syncs nothing.
- An idle memory still costs a copy and a hash of the kept backup for each
  ship. The fleet asks for the copy and does the hash.
- A memory that changed still ships a whole backup, at most one each
  `rpo_secs`.
- The close of the memory still takes one backup, in the engine.
