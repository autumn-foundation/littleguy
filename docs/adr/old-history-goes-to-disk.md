# ADR: Old history goes to disk

## Status

Accepted, 2026-12-31. Mark asked for the background flush and the sorted
cold tier of AletheiaDB 0.7. Roadmap entry
[old-history-goes-to-disk](../roadmap/old-history-goes-to-disk.md).

## Context

AletheiaDB kept each version of each node and edge in memory. The memory
of an agent runs for months and never forgets a version, so that part only
grows. AletheiaDB 0.7 moves old versions to sorted files on disk on a
thread of its own, when cold storage is on.

Two rules of this repository apply to work in the background. It must not
block a read or a write of the memory (ADR
[`embeddings-fill-in-the-background`](embeddings-fill-in-the-background.md)),
and it holds the Sprite awake (ADR
[`background-work-holds-the-sprite`](background-work-holds-the-sprite.md)).

## Decision

- **Cold storage is on for each memory directory**, with the flush of the
  engine and its limits: once a minute, for a version that is one hour old
  and not current. `disk_settings` holds this for the plain store, for the
  durable fleet and for the copy of a move to new embeddings. A store in
  memory has none.
- **Each open uses these settings.** An engine without them still opens, but
  it does not see the versions on disk.
- **The files live in the memory directory**, `cold.redb.sorted/`, with a
  short text in `cold.redb`. So a copy or a move of the directory takes them.
- **The flush does not hold the Sprite.** The hold is for work of more than
  one second, and a flush is shorter: 25,584 versions took 0.44 s. The rest
  after that is a few versions a minute. A pause in a flush does no harm. No
  call waits for it, so nothing times out. It goes on at the next wake. A
  version leaves memory only after its file is on disk, so a stop loses none.
- **The health counts both tiers.** `node_versions` and `edge_versions` keep
  their meaning, `on_disk` is new, and `flush_error` says why the last flush
  failed. The hourly sample logs that error. The engine logs nothing itself.

## Measurements

One store with 15,152 nodes, 53,244 node versions and 8,553 vectors of 1,536
dimensions, from 6,553 edits and 2,000 episodes. Release build, 4 cores.

| | All in memory | Old versions on disk |
|---|---|---|
| Resident memory after an open | 255 MB | 252 MB |
| Live heap after an open | 190 MB | 186 MB |
| Size of the directory | 244 MB | 200 MB |
| One backup | 0.46 to 0.51 s | 0.65 to 0.84 s |
| Peak memory of a backup | 846 MB | 849 MB |
| Write, p99, with backups beside it | 4.0 to 4.2 ms | 2.9 to 3.2 ms |
| Read, p99, with backups beside it | 0.24 to 0.26 ms | 0.27 ms |

With a flush of 26,168 versions beside them, the p99 of a write was 3.7 ms
and that of a read 0.25 ms. Without a flush they were 3.3 ms and 0.33 ms.

**The memory of an agent gets little smaller.** A changed fact is a new node
here, and the current version of each node stays in memory. The old versions
share their vector with the current one, and the vectors are most of the
memory. The gain is the disk, and a limit on nodes that change often.

## Alternatives

| Option | For | Against |
|---|---|---|
| **The flush of the engine** | No code here. The engine proves that no version is lost | No hold of the Sprite |
| `auto_flush = false`, and a loop of littleguy that calls `flush_history` | The call holds the Sprite | A second timer, for work that is below the limit of the hold |
| A shorter age than one hour | Less memory at once | An hour of versions is small, and a recent one is read more |
| Leave cold storage off | A backup stays 0.2 s faster | All history stays in memory for good |

## Consequences

- A backup reads the versions on disk, so it takes about 40% longer. With
  `[durability]` that is one backup at most each `rpo_secs`, and none while
  the memory does not change.
- `memory_health` answers carry two more fields. An older zerg ignores them.
- There is no way back to AletheiaDB 0.6 with the same directory (ADR
  [0047](0047-memory-on-aletheiadb.md)).
