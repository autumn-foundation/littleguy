# ADR: The memory moves to new embeddings

## Status

Accepted, 2026-12-06. Amended the same day by
[ADR: embeddings fill in the background](embeddings-fill-in-the-background.md):
the move no longer calls the embedder. Its embed step takes the old vectors
off the copy, and the background fill embeds the nodes after the switch.
Roadmap entry
[memory-moves-to-new-embeddings](../roadmap/memory-moves-to-new-embeddings.md).
Mark asked on 2026-12-06 to switch his agents from the hashing embedder
(256 dimensions) to `openai/text-embedding-3-small` over OpenRouter (1536
dimensions), with no fact lost. It amends
[ADR 0047](0047-memory-on-aletheiadb.md).

## Context

ADR 0047 records the embedder and its dimensions in the memory directory.
Another model of the same dimensions embeds every node again at start.
Other dimensions fail the start, because the vector index of AletheiaDB
has one length. The only way through was a new directory, which loses
every fact, episode, note and link.

The vector index is derived data. The directory keeps it in
`indexes/indexes/vector/`, and a start rebuilds it from the current
nodes. A copy of the directory without that folder opens with no index,
takes vectors of any length, and builds an index of the new length at
its next open. An experiment on AletheiaDB 0.3 showed this.

## Decision

A start that finds other dimensions moves the memory to the new embedder:

1. **Copy.** It copies `memory.aletheia` file by file to
   `memory.aletheia.next`, without the vector index and the record of the
   temporal vector index. It syncs each file and folder. It reads the
   copy before any change: the node count of each label, and an FNV-1a
   digest of the ids, properties and links of its nodes, without the
   embeddings. The journal keeps these sums.
2. **Embed.** It embeds each current node of the copy whose vector does
   not have the new length, in batches of 64. Each batch is one write, and
   the journal records the count after it. A call that may pass on a
   retry (a rate limit, a transport error, an unavailable endpoint) waits
   1 s, then twice as long each time, up to 60 s, for 10 calls in all. A
   rate limit also halves the batch. A node with no text loses its stale
   vector, because the new index refuses one.
3. **Check.** It records the new embedder in the meta node of the copy,
   then opens the copy with an index of the new length. The index must
   build. Each label must keep its count and digest. Then the journal
   says `ready`.
4. **Switch.** It renames `memory.aletheia` to
   `memory.aletheia.backup-<old dims>-<start ms>`, then the copy to
   `memory.aletheia`, and syncs the folder after each rename. The journal
   says `done`. The store opens as usual.

The journal is `memory.aletheia.migration.json`. Each write goes to a
temporary file, which is synced and renamed. The lock file of the
directory stays held through the whole move.

`littleguy_core::reembed::step` reads the phase of the journal and which
of the three directories exist, and names the next action. Each start
runs it in a loop:

| Phase | Disk | Action |
|---|---|---|
| copying, embedding | no memory directory | stuck: touch nothing |
| copying, embedding | config asks for another model | remove the copy, record a rollback |
| copying | memory | copy again |
| embedding | memory and copy | embed what waits |
| ready | memory and copy | memory becomes the backup |
| ready | copy and backup | copy becomes the memory |
| ready | memory and backup | record `done` |
| done | any | open |

So a crash at any point resumes at the next start, and the embedded
batches stay embedded. Before the check, the memory directory is never
touched. To roll back, the owner sets `[memory.embeddings]` back to the
old model. After the check, the move only goes forward, and each step is
a rename.

`formal/verus/src/reembed.rs` proves the critical invariant: no step loses
the last whole copy of the memory. It also proves that no step before the
check renames the memory, that a discard drops only an unchecked copy,
that the switch ends in three steps, and that the copy becomes the
memory only when every label keeps its count and digest.

`lg embeddings` prints the journal: the models, the phase, how many nodes
the move embedded, an error that stopped it, and the backup. `--json`
prints the journal as it is. It reads the file, not the daemon, so it
works while `lg serve` is still starting. The daemon logs each batch.

## Consequences

- Every fact, episode, note, link and version stays. The copy is a copy of
  the files, so ids and times do not change. Only the current
  `embedding` of each node changes.
- An old version keeps its old vector. A recall as of a time before the
  move does not read the temporal vector index, as after a change of model
  of the same dimensions (ADR 0047).
- After the move, each write embeds only its own new text. Nothing is
  embedded again until the model changes again.
- The move needs free disk for one more copy of the directory. A full
  disk stops the copy, and the memory stays as it was.
- The backup stays until the owner removes it. A later move keeps its own
  backup.
- `lg serve` binds its address before the daemons start (amended
  2026-12-06, after an agent on a Sprite went silent during its move).
  Until the daemons serve, each hook answers 503 with `Retry-After: 15`
  and a body that says `lg is starting`, with the progress of each move
  in flight. zerg shows that body. A start
  that fails stops lg, and its service starts it again. On a Sprite, a restart during the move
  resumes it.
- A Sprite pauses about a minute after its last inbound request, and a
  move answers few. So `lg serve` holds the Sprite task `lg-start` on
  `/.sprite/api.sock` until its daemons serve, refreshed each minute with
  an expiry of five minutes ([ADR 0051](0051-littleguy-on-a-sprite.md)).
  The move then ends with no one awake to poke the Sprite. M5.5 holds
  the task `lg-runs` for each run after the start.
- A second `lg serve` on one database fails before it binds, with the
  lock in its message.
- The move depends on the folder layout of AletheiaDB 0.3. The tests open
  the moved directory, so an upgrade that changes the layout fails them.
