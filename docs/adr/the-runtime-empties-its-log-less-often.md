# ADR: The runtime empties its log less often

## Status

Accepted, 2026-12-31. Roadmap entry
[the-runtime-empties-its-log-less-often](../roadmap/the-runtime-empties-its-log-less-often.md).

## Context

The replicator empties the WAL of a runtime file at 16 MiB, the default of
autumn-web. Two events there make it copy the whole file again:

- **A write lands beside the checkpoint.** The log names it. `autumn-coder`
  had 13 in the three days to 2026-12-31. Its file is 3.1 GB, and a copy took
  up to 484 s on the disk of its Sprite.
- **A reader blocks the checkpoint.** SQLite then folds the whole WAL, but it
  cannot empty it. The next write starts the WAL over, so the replicator
  loses its place. No log line names it. It most likely caused the copy of
  18:42 UTC that day: the WAL stood just over 16 MiB, and a checkpoint was
  blocked.

Each checkpoint is one chance for either event.

## Decision

The WAL of a runtime file may grow to 64 MiB. The tenant database and the
memory keep 16 MiB: they hold megabytes, so a copy costs little.

The steps of ADR `the-runtime-folds-its-log-in-steps` still fold the WAL as
it grows, so the checkpoint at the end has little left to copy.

## Rejected

- **Wait for autumn-web.** Its next release narrows the first event. A copy
  stays costly, and rarer checkpoints help with both events.
- **No bound.** An open after a crash reads the whole WAL.

## Consequences

- A busy agent makes about a quarter of the checkpoints. The number of full
  copies should fall with them. The fleet logs will show it.
- The WAL takes up to 64 MiB of disk, and more during a long copy.
- An open reads up to 64 MiB of WAL, so a start can take some seconds longer.
- A start still copies the whole file once.
