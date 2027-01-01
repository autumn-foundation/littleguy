# ADR: A lost workspace starts empty

## Status

Accepted, 2026-12-26. Mark chose "Start empty and tell me" over a button on
the Files page. Issue #677. It amends
[ADR the-workspace-is-encrypted-at-rest](the-workspace-is-encrypted-at-rest.md),
whose recovery from a lost key left the file tools broken. Its roadmap entry is
[a-lost-workspace-starts-empty](../roadmap/a-lost-workspace-starts-empty.md).

## Context

The engine keeps the workspace as snapshots under `workspace/`, and the
state of the assistant names the newest one, its head. Mark saw this on the
Files page of zerg:

```
[Decode] the workspace head is not in the store
```

Two causes give that error.

- **The files are gone.** `[durability]` ships the tenant database, the
  runtime and the memory. It does not ship `workspace/`. A home on a new
  disk, such as after **Replace Sprite** in zerg, gets the state back and
  not the files. An owner who lost the ring key and moved `workspace/` away
  is in the same place. Each file tool then fails, a write too, and the op
  ends with no answer. No restart repairs it.
- **An op is ending.** An op that changed the files deletes the older
  snapshots first. Then it delivers its answer, keeps its episode and can
  run a consolidation of the memory. Only then does it commit its state. A
  page that reads the state in that gap has a head that is gone. The files
  are safe.

## Decision

- **A start clears a lost workspace.** `Daemon::know_marks` runs before the
  first drive. When the head is not in the store, it sends
  `Control::ResetWorkspace` once per head. The file tools then work.
- **The first write can still be waiting** (#712). If its op pauses for
  approval, the committed state has no head yet. When the files disappear
  before restart, the next message after the decision must be able to save
  a file without another restart.
- **A newer snapshot is no loss.** A stop in the gap above leaves the old
  head in the state and the new snapshot on the disk. The op resumes and
  brings it in. So the start clears nothing while the store holds a newer
  snapshot. `lost_workspace::lost` decides, and Verus proves it.
- **An older snapshot is kept.** The reset deletes it, and after a restore
  of an old checkpoint of the disk it is the best copy left. So the start
  first copies each one to `workspace.before-<generation>/`, beside
  `workspace/`. A copy that fails stops the reset.
- **A wake tells the owner.** The start books a wake that is due now. Its
  note tells the assistant to say that the files are lost, and to name the
  ones that it remembers. It needs `[tools] plans`. The log warns in every
  build.
- **The Files page follows the newer snapshot.** With exactly one newer
  snapshot, the page shows that one: it is the head that the op commits.
  With more than one, the deletion still runs, so the page looks again for
  half a second. With none, it says in plain words that the files are gone.

## Options

| Option | For | Against |
|---|---|---|
| **Clear at start and tell** | The assistant works again with no press. Heartbeats keep their turn | An old `workspace/` that turns up later cannot go back in place |
| A button on the Files page | The owner can first put an old folder back | The file tools stay broken until the press, and an unattended agent loses each run that uses one |
| Ship `workspace/` to the replica | Nothing is lost | It is more work: the replica must not drop a snapshot before the state that replaces it ships. It does not help a lost key |

## Consequences

- The files themselves are still lost with the disk of a home with no
  `[durability]`. With it, they ship and come back
  ([ADR](the-workspace-ships-to-the-replica.md)), and this decision stays as
  the fallback.
- Two databases in one folder shared `workspace/` (issue #678). Now each one
  has its own folder, and a newer snapshot counts only when the run of this
  database recorded it
  ([ADR](each-database-has-its-own-workspace.md)).
- A snapshot that is there and does not decode, such as with a wrong key,
  is not a loss. The start leaves it.
