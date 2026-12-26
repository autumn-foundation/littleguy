# ADR: The Elder Brain

## Status

Accepted, 2026-12-24. Mark asked for a data warehouse of the memory of all
agents, named it the Elder Brain, and approved it with read access for
agents and with an eviction of bad facts by the owner. zerg ADR
`the-elder-brain` holds the other half: the Sprite, the page and the tool
of the agents.

## Context

Each assistant keeps its own memory. An owner with ten assistants cannot
see what they know together: which facts they share, where they disagree,
and which assistant knows a thing at all.

- **A running memory takes one handle.** AletheiaDB locks its directory,
  so no second process reads it.
- **An assistant sleeps.** A read through each `lg serve` would wake every
  Sprite of the fleet.
- **A backup is there already.** With `[durability]`, each assistant ships
  its memory to its bucket as a generation with a `snapshot.backup`.
- **Not every entry may leave its assistant.** An entry with the outside
  tag came from a page or a message. A held write waits in `memory.db`,
  which is not in the backup.
- **zerg is small.** It runs in 512 MB, and it restores no memory.

## Decision

- **`lg-brain` is a binary of its own**, in the crate `littleguy-brain`. It
  runs on one Sprite for each owner, and it serves with autumn-web. `lg`
  never links DuckDB. The release publishes both binaries. The crate lives
  here because this repository owns the shape of a fact and its rules.
- **A build reads backups, never a running memory.** zerg sends a
  short-lived link to the newest backup of each assistant. The build
  downloads one, checks its length and SHA-256, restores it, reads its live
  `Fact` nodes, and deletes it. Then it takes the next one. So no assistant
  wakes, no memory waits for a lock, and the Sprite holds one restored
  memory at most.
- **It reads the facts, not the Parquet export of AletheiaDB.** The design
  first used that export. The export writes every node, with the episodes
  and the embeddings, to the disk of a second Sprite, and the build then
  drops nearly all of it. A read of the `Fact` nodes leaves only the facts.
- **Each assistant has one Parquet file, and DuckDB queries them.** A build
  replaces a file through a rename. A backup that fails keeps the older
  file, with its error in the status. A backup that did not change is not
  read again.
- **Only allowed facts enter.** An entry with the outside tag stays out. So
  do episodes, notes, research findings, held writes, ended facts and
  embeddings. Two assistants can use two embedding models, so their
  vectors do not compare.
- **The digest names a fact.** It folds the date, the episode list, the
  letter case, the spaces and the order of a list. It keeps every other
  sign, so `C` and `C++` stay two facts. Two assistants that hold one
  digest share the fact.
- **Three views.** *Shared* lists the facts that two assistants or more
  hold. *Differs* lists the subjects with one relation and different
  objects across assistants. It gives leads, not errors: "likes tea" and
  "likes jazz" can both be true. *Search* ranks by the words that match.
- **The warehouse holds no policy.** Each query names the assistants that
  it may read, and the digests that the owner evicted. The list of
  evictions is a required field, so a caller that forgets it gets an error.
  An eviction, an undo and a removed assistant then take effect at the next
  query, with no build. An evicted fact stays out of later builds too,
  because its digest does not change with a new date.
- **An eviction does not change the assistant.** It hides the fact in the
  Elder Brain. The new owner request `memory_end` ends the fact in one
  assistant, when the owner asks for that too. It needs the whole entry, so
  a stale page ends nothing. The entry joins the ended entries, and `lg
  memory restore` brings it back. CLI: `lg memory end <entry>`.
- **A build holds the Sprite** with a task of the Sprite API, as ADR
  `background-work-holds-the-sprite` asks.
- **A crash leaves no private file.** The next start clears the temporary
  directory. The book of the builds names the backup that the process read
  when it stopped. That backup gets the error, and later builds read it
  last, so one large memory never keeps the others out.
- **A read that hangs ends alone.** A download has 15 minutes, and a restore
  has 10. Then the backup gets the error, and the build goes on. Nothing can
  stop the thread of a restore that hangs. So `lg-brain` exits after that
  build, and the Sprite starts it again. The status names the backup that a
  build reads, and for how long already.
- **The crate has a gate of its own.** DuckDB is a large C++ build. So
  `cargo xtask brain` runs clippy and the tests of this crate, in a CI job
  of its own. The other commands leave the crate out, and the coverage
  bound does not count it.

## Consequences

- The Elder Brain is as fresh as the last backup and the last build. Each
  answer gives the time of the build.
- An assistant with no replica has no backup, so it does not take part.
- A fact that two assistants write in other words has two digests. It does
  not show as shared, and an eviction of one does not hide the other.
- An assistant with `[memory] outside = "off"` tags nothing, so its facts
  cannot be screened. zerg marks it on the page and leaves its facts out of
  the answers to agents. Facts from before 2026-12-12 carry no tag either,
  because the tag is that old.
- `cargo tree -p littleguy` shows no DuckDB. The store seam (ADR
  `postgres-mode-waits-for-a-second-writer`) is about `lg`, so it does not
  count this crate.
- DuckDB 2.0 comes from `duckdb` 1.20001. The 1.105xx versions pin an older
  `comfy-table` than AletheiaDB takes, so the two do not build together.
