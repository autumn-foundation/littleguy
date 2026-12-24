# ADR: Drift of a topic

## Status

Accepted, 2026-12-18. The fourth engine of
[ADR: explore through a copy](explore-through-a-copy.md), after
`themes`, `audit` and `related`. Roadmap entry
[drift-of-a-topic](../roadmap/drift-of-a-topic.md). It amends
[ADR: explore the memory](explore-the-memory.md) §1 and §3 and
[ADR: explore through a copy](explore-through-a-copy.md) §1, §3 and its
reverse brainstorm: a view may count ended facts inside a centre or a
count, though never show one as a row.

## Context

The owner asked for the temporal engines of AletheiaDB. Aura, Thermos
and Kairos each read the history of one node with `get_node_history`:

- Kairos lists the versions where the vector jumped at least a threshold
  from the last jump.
- Thermos sums the Euclidean steps between the versions of a valid-time
  window.
- Aura weighs each version by its age and measures how far the newest
  lies from the weighted mean. A half-life of 0 weighs each the same.

The store keeps each version of a fact as a node of its own, with
`added_ms` and `ended_ms`. A node of the store has its own history only
from a vector fill, a move to new embeddings and its end. So the engines
on the store would measure fills, not changes of meaning.

The drift alarms and `find_drift_in` of AletheiaDB need a temporal
vector index and anchor on transaction time. They also write alarm
nodes. They do not fit.

## Decision

### 1. The view

`explore` gets a `drift` view: how what the memory held about a topic
moved over time (`AletheiaStores::drift`). It takes a `topic`, 2 to 12
`buckets` (6 by default), a `pool` of 10 to 1 000 facts (200 by
default), a jump `threshold` from 0.01 to 1 (0.1 by default) and a
`limit` of 1 to 10 rows per jump (3 by default).

### 2. The pool

- The view scans every fact of the facts scope, ended ones included,
  inside the engine. It scores each vector where it lies, and keeps
  those with a finite vector of the size of the store that point the
  same way as the topic, the nearest `pool` first. Only those copy their
  vector. It then sorts them by id, so the mean sums in one order on
  each call.
- A fact with the outside tag counts as `outside` and stays out, as in
  `related` (amended 2026-12-24, issue #507). A page that the assistant
  read could otherwise plant a jump, and the view would report it as a
  change of its own mind. The count shows that such facts exist, and
  `thread` and `typical` still list them, each with `"outside": true`.
- A fact with no add time came from `memory.db`. It counts as `undated`
  and stays out. A fact with no vector of the right size waits for the
  fill. It counts as `waiting` and stays out.

### 3. The buckets

- The span runs from the oldest add of the pool to now, in equal
  buckets. `littleguy_core::explore::bucket_end` gives each end in exact
  integers, and `formal/verus/src/explore.rs` proves that each end lies
  in the span, that the last is its end, and that no end comes before
  the end of an earlier bucket. The store holds the count from 2 to 12,
  whoever calls, so the copy holds at most twelve versions.
- At each end the memory held the facts added by then and not ended by
  then (`littleguy_core::recall_window::fits` with `Window::Then`). The
  normalized mean of their vectors (`drift_alarm::centroid`) is the
  centre of the topic then. A bucket that holds fewer than three facts
  has no centre.
- Each bucket gives the facts `held`, those that `entered` and those
  that `left` in it, and the `step`: the cosine distance of its centre
  from the centre before (`drift_alarm::metric_distance`).
- A span shorter than the buckets, or fewer than two centres, is
  `insufficient`. The view then builds no copy.

### 4. The copy

The copy holds one node, the topic. Each centre is one version of it,
with the end of its bucket as its valid time, one commit each. Then:

- Kairos gives the `jumps`: each centre at least the threshold from the
  centre of the jump before. Version `k` is centre `k - 1`, and the
  transaction times of Kairos are never shown.
- Aura, with a half-life of 0, gives `divergence`: how far the last
  centre lies from the mean of all of them.
- Thermos gives `path`: the Euclidean length of the walk through the
  centres.
- `net` is the cosine distance of the last centre from the first, on the
  scale of each `step` and each jump. `reach` is their Euclidean
  distance, on the scale of `path`: the path equals the reach when the
  topic moved in a straight line.

### 5. The rows

The rows of a jump are the facts that entered after the jump before and
by this one, and stand now. Each passes `keep` with `Window::Now`, the
closest to the new centre first. An ended fact never shows as a row.

### 6. The meaning of time

`added_ms` and `ended_ms` are when the memory held a fact, not when the
fact was true. The answer and the description say "held". The copy
writes them as valid time only so that the engines read them.

### 7. A feature

`explore-history` holds the view, on by default, and needs
`explore-copy`. It adds no plugin feature: `explore` already compiles
the temporal engines.

## Consequences

- The assistant can ask how its memory of a topic moved, and see which
  facts came in at each jump.
- A call reads every fact of the facts scope once, as `stale` does, and
  builds a copy of at most twelve versions of one node.
- A centre moves when the memory grows on a topic, not only when it
  changes its mind. Each bucket shows what entered and left, so the
  assistant can tell the two apart.
- The steps depend on the embedder. The answer shows every step and the
  threshold, so a jump is a hint, not a verdict.

## Alternatives

| Option | Verdict |
|---|---|
| The engines on the store | Rejected. A node of the store has no history of meaning. |
| The drift alarms or `find_drift_in` | Rejected. They need a temporal vector index, anchor on transaction time, and write alarm nodes. |
| One copy node for each chain of `REPLACES` | Deferred. Chains are short, and they answer a question about one fact, not a topic. |
| Our own math, with no copy | Rejected. The owner asked for the engines, and the copy is twelve versions. |
| Thermos temperature | Left out. It divides by the length of the span, which the bucket count already sets. |
