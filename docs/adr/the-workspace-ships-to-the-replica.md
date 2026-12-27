# ADR: The workspace ships to the replica

## Status

Accepted, 2026-12-26. Mark asked for it first, because a new Sprite loses
the files of its agent. It is the third option of
[ADR a-lost-workspace-starts-empty](a-lost-workspace-starts-empty.md), which
stays as the fallback. Its roadmap entry is
[the-workspace-ships-to-the-replica](../roadmap/the-workspace-ships-to-the-replica.md).

## Context

`[durability]` ships the tenant database, the runtime and the memory. The
files of the workspace are snapshots in `workspace/`, and they did not ship.
A new disk then had a conversation that names files that are gone.

The engine deletes an old snapshot when an op ends, and only then commits
the state that names the new one. The replica gets both by two paths, so a
plain copy of the folder can hold a state with no snapshot for it.

## Decision

- **The snapshots ship beside the runtime.** The thread that ships the
  runtime copies each snapshot and each reset marker to
  `<tenant key>/workspace/<scope>/<key>`. It uses the same interval and the
  same hold on the Sprite. A pass with nothing new sends no request.
- **A snapshot ships before the state that names it.** Each pass ships the
  files, then the runtime, then the files again. The second time catches a
  snapshot that an op saved during the tick.
- **An old snapshot leaves last.** It leaves the replica when the disk
  dropped it, each file of the disk is in the replica, and the runtime then
  shipped to its end. A host deletes no snapshot newer than its own newest
  one, so an old host never deletes the files of the next one. A disk with
  no files deletes nothing. `workspace_ship::may_prune` decides, and Verus
  proves it.
- **The files come back before the runtime.** They come back when the
  runtime does: it is missing with `restore_missing`, or another host held
  the tenant. A download that fails stops the start, and the next start does
  both again. So the start never clears a workspace that the replica has.
- **A failed file does not stop the runtime.** The conversation still ships,
  and the log warns.
- **The bytes ship as they are.** An encrypted snapshot stays encrypted. Its
  data key ships beside it, sealed by the ring, at
  `<tenant key>/workspace-key`. A new disk adopts the key before the house
  keys open. No other house key ships.
- **A side thread ships its own files.** Each side thread (ADR
  `a-littleguy-has-side-threads`) has a `workspace/` beside its runtime. It
  ships under the replica key of the thread while the thread is open. The
  data key is the one of the owner, so it comes back at each restore, also
  when the main chat has no files.

## Options

| Option | For | Against |
|---|---|---|
| **Copy each snapshot beside the runtime** | Small, and it needs no change of the engine | A disk that dies in the short time between a tick and the second upload loses the last change. The older snapshot comes back, and the start sets it aside |
| Stop each save while the runtime ships | The replica always matches one moment | A slow replica then blocks the file tools |
| Keep the snapshots in the runtime database | One path ships both | It is an engine change, and each change of a file writes the whole workspace to the WAL |
| Copy the folder on a timer | Simple | A copy can miss the file that the state names |

## Consequences

- An agent needs an `lg` with this change on the old Sprite before **Replace
  Sprite**. An older one did not ship its files.
- A start ships each current snapshot once more, because an upgrade to an
  encrypted snapshot keeps its name.
- A disk that has its runtime and not its `workspace/` gets nothing back. An
  owner who lost the ring key moves that folder away on purpose.
- An encrypted workspace that comes back needs the same ring. A start with
  no `LG_SAN_MATEO_KEY` stops and names it.
- The folders `workspace.before-<generation>/` do not ship.
- Two databases in one folder share `workspace/` (issue #678), so each one
  ships the files of both.
