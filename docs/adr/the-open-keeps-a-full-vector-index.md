# ADR: The open keeps a full vector index

## Status

Accepted, 2026-12-23. A Bolt performance run measured a restart.

## Context

The memory of `lg serve` searches by meaning through an HNSW index of
AletheiaDB (ADR 0047). When the store opens, the engine makes that index
complete by itself: it loads the index files of the directory, and the
replay of the log puts each later vector into it. When the directory has
no index files, the temporal vector index makes the index from the nodes.

The plugin setting `auto_vector_index` then runs `rebuild_vector_index`
on every open. It adds the vector of each node again. The engine takes
each one as an update: it removes the old entry and inserts a new one.
An open that recounts (ADR `the-memory-recounts-after-a-replay`, superseded
2026-12-24) opens the store twice, so it pays twice.

`cargo xtask profile daemon --messages 300 --restart` put a number on it.
The memory held 315 vectors. The start added 945, three for each, and that
took 404M of its 749M instructions (54%). The cost grows with the memory
and with the length of a vector: the run used 256 numbers, and a hosted
embedder gives 1,536 or more. The daemon answers nobody until the store
is open.

## Decision

`AletheiaStores::open` leaves `auto_vector_index` off and decides itself,
in two steps.

Before the open, `index::drop_unordered` reads when the last save wrote its
files. A whole save writes the nodes, then the vectors, then the manifest.
When the times show another order, a save did not end, and the function
removes the vector index files.

After the open, `index::ready` compares the length of the
index with the number of nodes that have a vector:

- the same number: the index stays as it is;
- another number, or no index: `rebuild_vector_index` fills it.

Then it turns on the temporal vector index, as the plugin did.

The count finds a vector that is missing. It cannot find one that is old.
The engine puts a vector into the index in the replay only when it differs
from the vector of the node. So when a daemon dies after it saved the nodes
and before it saved the vectors, the replay leaves the old vector in place.
The order of the files finds that case. A test failed on it before the
first step existed.

## Alternatives

- **Compare each vector.** The engine gives no read of one vector of the
  index. A search for each node costs about as much as the fill.
- **Skip only the fill of the recount.** The index then fills once, not
  never, and most of the cost of a short open stays.
- **Change the plugin.** That is the better home. This repository works
  with the published crates, so it takes the plugin version later.

## Consequences

- A start after a clean stop runs no fill of its own. With the temporal
  vector index on, the engine still adds each vector once when it restores
  that index. After 300 messages a start adds 315 vectors, not 945, and
  takes 445M instructions, not 749M (-40.6%).
- A start after a crash fills the index as before when a save was cut, or
  when the daemon saved nodes later than vectors.
- A lost or cut index still fills. The tests of `aletheia/index_tests.rs`
  take index files away and swap in old ones.
- A fill at the start of a move to new dimensions meets vectors of the old
  length, and the open fails. So a failed open reads the dimensions that
  the directory records (`other_dimensions`). When they differ from the
  config, the memory moves, as it does with a kept index.
- The check reads each node with a vector once. It computes no distance.
- The index keeps the graph of links that it was saved with. Before, each
  start linked each vector again. The search is approximate in both cases.
  Against an exact search over the 315 vectors, the best 20 held 99.92% of
  the right ones with the kept index and 99.94% with a new fill. Hits with
  nearly the same score can change places.
- Originally a durable fleet filled its index at each open.
  The fleet opens and restores that directory, so its file times say less.
  It adopted the first step on 2026-12-28 and the second on 2027-01-01.
- Remove both steps when the open of the plugin skips a full index itself.

## Update, 2026-12-28: files that do not agree

Two fleet agents served with no memory after an upgrade: "the vector
operation is not valid". A save writes the vectors, then the ids of their
nodes. When a stop cuts the save between them, the vector file holds a key
that no id names. The fill gives that key to the next node without an id,
and the engine refuses it as a duplicate. So each later open failed too.

The cause comes from a test that fails with the same error. The files of
the two agents were not read.

- **A durable open runs `drop_unordered` too.** At the time, a fleet
  open filled the index from each node anyway.
- **An index that the engine refuses goes, once.** The times of the files
  can agree on a volume that came back from a copy. So when an open fails,
  lg takes the vector index files and the record of the temporal vector
  index away, and opens again. Both are derived data. The nodes, the history
  and the log stay as they are.
- **The old index files stay.** Both cases move them to
  `<directory>.old-index-<ms>` beside the memory, and never delete them
  there and then. The newest two copies stay, for a look at the cause.
- **A locked directory stays as it is.** The error of another open handle
  removes nothing.

## Update, 2026-12-31: AletheiaDB 0.7

- **The engine skips an index that a cut save left** (AletheiaDB#4286). The
  open then fills a new one, with no failed open first. The second try of lg
  stays for other damage, such as other settings of the temporal index.
- **Files of a background save stay when they hold the whole log.** That save
  writes the vectors before the nodes. Before 0.7 each close saved all files
  again in the other order. Now a close writes nothing when nothing changed.
  So an idle agent closed on files that the first step took for a cut save,
  and each start filled the index again. Now the first step also reads the
  log after the LSN of the manifest. When it has no entry there, each file
  holds the same last write, and the index stays.

## Update, 2027-01-01: recall after a restart (#836)

A full index need not return all its vectors. With eight matching facts,
a removed fact and many equal episodes, a search after a restart could
return none. A fleet now checks the index before filling it too. This
check runs inside the fleet open so a failed fill still takes the usual
retry path.

Even a plain open can lose hits when the temporal index restores. For a
memory of at most 4,096 nodes (the recall candidate cap), search the
live vectors directly by cosine and break ties by node id.
The result then depends on the stored vectors, not the links
of the saved index. Past snapshots still use the temporal index.
