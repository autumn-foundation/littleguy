# ADR: Embeddings fill in the background

## Status

Accepted, 2026-12-06. Roadmap entry
[embeddings-fill-in-the-background](../roadmap/embeddings-fill-in-the-background.md).
It amends [ADR 0047](0047-memory-on-aletheiadb.md) and
[ADR: the memory moves to new embeddings](memory-moves-to-new-embeddings.md).

Mark, 2026-12-06: "compaction and all that should be background work,
should never interrupt io". His agent `prompt` wrote no memory while a
move to new embeddings ran.

## Context

Embedding work ran in the foreground in four places:

1. A move to other dimensions embedded every node of the copy before the
   store opened. The daemon served 503 until the last batch came back.
2. A new model of the same dimensions embedded every node at the open.
3. Each open embedded the nodes that waited, before the daemon started.
4. That pass held the memory write lock across every call to the
   embedder, backoffs included. A memory write waited for the whole pass.

The embedder is a remote API with rate limits. A pass over a large store
takes minutes, and a rate limit makes it longer.

## Decision

No upkeep of the memory blocks a read or a write.

- **The open never calls the embedder.** A node that waits for a vector
  waits for the fill.
- **The move takes the old vectors off.** Its embed step sets the
  `embedding` of each node of the copy that holds a vector of the old
  length to null, in one local write, and records the new embedder. The
  check, the switch and the backup stay as they were, and so does the
  proof of the step kernel. The step keeps the name `embedding` in the
  journal, so a journal on disk still decodes.
- **A new model of the same dimensions takes every vector off** at the
  open, in one local write. An old vector and a new query do not compare.
- **`AletheiaStores::fill` embeds the nodes that wait.** It reads them,
  embeds one batch with no lock, and takes the write lock only for the
  write of that batch. The write reads each node again, and skips a node
  whose text changed or that has its vector since the read. A retry waits
  and doubles its wait, and a rate limit halves the batch. One pass runs
  at a time: a second call returns at once.
- **One text that the provider refuses does not stop the pass.** A
  provider answers a text over the input limit of its model with a 400.
  Before, that one text failed its batch on every pass, and the nodes
  after it never filled (agent `prompt`, 2026-12-11: 65 of 441 nodes).
  Now the pass halves the batch until it finds the text, skips it and
  goes on. The batch grows back after each call that passes. Three
  refusals of single texts in a row stop the pass, since the provider
  then refuses each text, as with a wrong model or URL. The health counts
  the texts that the pass skipped (`skipped`, `skip_error`). The
  embedder also cuts each text to 8,000 characters and quotes the reason
  of the provider in its error.
- **`lg serve` runs the fill beside the loop**, at the start and then
  every five minutes. A failed pass only logs. `lg run` runs one pass
  (ADR `one-task-from-the-command-line`).
- **The health reports the fill** (`embedding` in `memory_health`):
  whether a pass runs, how many nodes waited, how many it filled, how
  many it skipped, and the last error. `lg memory` prints it.
- **lg does not save the indexes.** AletheiaDB saves them on its own
  thread.

## Consequences

- The agent serves within seconds of a move or a model change.
- Until the fill reaches a node, a recall does not find it by meaning.
  The fill reports its progress, so a page can say so.
- A memory write waits at most for one batch write of the fill.
- The move needs no embedder settings. `AletheiaStores::open_with` is
  gone, and the settings go to the fill.
- A rollback to the old model before the check keeps the old vectors.
  After the switch, the backup holds them.
