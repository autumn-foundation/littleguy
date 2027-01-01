# ADR: Each database has its own workspace

## Status

Accepted, 2026-12-30. Issue #678. It amends
[ADR a-lost-workspace-starts-empty](a-lost-workspace-starts-empty.md) and
[ADR the-workspace-is-encrypted-at-rest](the-workspace-is-encrypted-at-rest.md).
Its roadmap entry is
[each-database-has-its-own-workspace](../roadmap/each-database-has-its-own-workspace.md).

## Context

The snapshots of the workspace were in `workspace/` beside the database,
whatever its name was. The scope inside it is the name of the assistant, and
that is the same for each database of one owner. The engine deletes each
older snapshot of a scope when an op ends. So with `--db one.db` and
`--db two.db` in one folder, a write of the second one deleted the files of
the first one, with no warning.

The first one then stayed broken. A start clears a lost workspace only when
no newer snapshot is there, because an op can resume with a newer one. Here
the newer one was from the other database, so each file tool failed for
good.

## Decision

- **The folder has the name of the database.** `lg.db`, the default, keeps
  `workspace/`. Each other name gets `<name>.workspace/`, such as
  `one.db.workspace/`. The full name counts, so `one` and `one.db` differ.
- **A start brings the files along.** When the folder of the database does
  not hold its head, the start looks in the other workspace folders beside
  it. The digest of a snapshot names its bytes, so a snapshot with the
  digest of the head is the head. The start copies it. The same step finds
  the files after a rename of the database.
- **A cut op keeps its work.** The start also copies each newer snapshot
  that the run of this database recorded. An op that a stop cut resumes with
  it. The head comes last, so a stop during the copy leaves no half copy
  that looks complete: the next start does it again.
- **A failed look clears nothing.** A folder that does not read can hold the
  files. So the start then skips the check of a lost workspace, and the next
  start looks again.
- **A newer snapshot counts only when it is ours.** The check of a lost
  workspace asks the run whether it recorded the digest. A snapshot of
  another database no longer hides a loss, so the file tools work again.
  `lost_workspace::lost` and its proof do not change. Only its input does.
- **`lg.db` spares the files of the others.** Its first write deletes each
  older snapshot in `workspace/`, and one there can be the only copy of the
  files of another database. Overlapping writes before the upgrade can
  leave both the head of `lg.db` and another snapshot there (#828). So
  with a head, any other snapshot key triggers a copy to
  `workspace.before-<generation>/` first, without reading the run. Even
  the same digest at another generation counts. The other database looks in
  that folder too. While the copy fails, each workspace write of `lg.db`
  fails too, and says why.
- **The step deletes nothing.** The old `workspace/` stays after a copy.
  Nothing proves that no other database needs it.
- **`lg keys remove workspace-key` looks at each folder.** It refuses while
  any workspace folder is there, and names them.

## Options

| Option | For | Against |
|---|---|---|
| **A folder for each name, and a copy at the start** | The path follows from the name. The default does not change | An old `workspace/` can stay behind |
| A scope for each database | One folder | The engine sets the scope from the id of the assistant |
| A file that says which database owns `workspace/` | No copy | The first start wins, also when the files are of the other one. A restore or a rename needs a repair |
| Refuse a second database in one folder | Small | It breaks a use that the README allows |

## Consequences

- One snapshot key alone cannot tell us whether two databases share that
  exact head. Start the other databases before `lg.db` writes if they may
  share it. Copying every lone head would keep a backup on every restart
  after a write.
- Files that an older `lg` deleted do not come back. The start clears that
  workspace, and a wake tells the owner, as after a lost disk.
- An owner can delete an old `workspace/` once each database of the folder
  started once. With an `lg.db` in the folder, it is in use.
- A downgrade does not find the files of a database with another name than
  `lg.db`. They stay in `<name>.workspace/`.
- The databases of one folder still share the memory: `memory.db` and
  `memory.aletheia`. They also share the pairings, the house keys and the
  threads. That is one owner with one memory, so it stays. A task that
  must not share them has its own folder.
- On a host with durable storage, the replica keeps its layout.
