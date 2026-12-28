# ADR: A memory that does not open

## Status

Accepted, 2026-12-06. Roadmap entry
[a-memory-that-does-not-open](../roadmap/a-memory-that-does-not-open.md).
An agent of Mark's stopped starting: AletheiaDB refused to replay its
write-ahead log ("a temporal rule was violated"), `lg serve` exited, and
its service started it again, over and over.

## Context

`lg serve` opened the AletheiaDB store before the daemon and stopped on
any error. One bad directory took the whole agent down: no chat, no
pages, no tools. The only way back was a config change by hand.

A daemon with no AletheiaDB store and memory on falls back to the SQLite
stores in `memory.db`. That fallback would write new memory beside the
directory, and the two would drift apart.

## Decision

- **A store that does not open does not stop lg.** `open_memory` logs
  the error and returns why. The daemon serves with the memory off.
- **No fallback write.** While the memory is down, the assistant runs
  with no memory store, so nothing goes to `memory.db` in its place.
- **The directory stays as it is.** lg does not move, repair or replay
  around it. A restart tries the open again. The vector index files are the
  one exception: they are derived data, so an open that fails moves them
  aside and tries once more (ADR
  [the open keeps a full vector index](the-open-keeps-a-full-vector-index.md)). AletheiaDB itself mends a
  version history that loops (ADR
  [a looped history mends at open](a-looped-history-mends-at-open.md)).
- **The memory health says why.** `memory_health` answers an error that
  quotes the open error and says the memory is off, so the zerg Memory
  tab and `lg memory` show it.

- **The pages say it.** The chat, the workspace, the history and the
  manage page show an alert with the cause while the memory is down
  (issue #493). `lg recall` answers the cause too, not "off". So does each
  change of the memory: keep, drop, restore, end and merge.
- **The error names its step.** The plugin gives each storage failure one
  fixed text, so no value leaks. So the open and the move from
  `memory.db` name the step they stopped at, with the place of the row and
  the row counts, and no value.

## Consequences

- An agent with a broken memory still chats, and its owner sees the
  reason on the Memory tab instead of a crash loop in the log.
- The agent forgets new turns while the memory is down. A fix of the
  store, then a restart, brings the memory back with nothing lost from
  before.
