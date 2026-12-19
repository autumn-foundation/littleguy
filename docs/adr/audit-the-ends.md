# ADR: Audit the ends

## Status

Accepted, 2026-12-17. The second engine of
[ADR: explore through a copy](explore-through-a-copy.md). Roadmap entry
[audit-the-ends](../roadmap/audit-the-ends.md).

## Context

The store links two entries in three ways:

- `ENDS` goes from a new fact to an older entry that it made false. The
  conflict check writes it after a remove, from a vector match at 0.55
  or more ([ADR: a fact ends what it makes false](a-fact-ends-what-it-makes-false.md)).
  The ended entry leaves the memory, from the `memory` or the `user`
  block.
- `REPLACES` goes from a new version of a fact to the old one. A
  `replace` of the `memory` tool writes it, and so does the
  consolidation pass, which rewrites the fact of one key.
- `CONTRADICTS` joins two findings of the research scope. The support
  pass writes it and marks both `disputed`.

Each edge says that its two ends speak of one thing. A vector match can
be wrong, and a replace can put one fact in the place of another. Then
a true fact leaves the memory, and nothing shows it.

Polygraph of AletheiaDB checks this. It takes one rule per edge label,
such as "the two ends are at least 0.5 alike", and lists each edge that
breaks its rule, with the cosine similarity of its ends.

Polygraph reads every node of the database and takes no node list. But
it has no `k`: no node crowds another out of its answer, and it reads
each edge once. Each littleguy has its own database, so it reads no
other owner. A copy would hold the same nodes, and cost a build.

The memory tool already takes held writes (ADR
[outside text is held apart](outside-text-is-held-apart.md)). `explore`
carries the `untrusted_input` label, since an entry can hold what a page
said. So an edit that the assistant sends after an `explore` call is
held or tagged by the policy of the owner.

## Decision

### 1. The view

`explore` gets an `audit` view. It runs Polygraph on the store itself,
with no copy, and keeps only the edges of the scopes of the caller
(`AletheiaStores::audit`).

- It checks the `ENDS` and `REPLACES` between facts of the facts scope,
  and the `CONTRADICTS` between findings of the research scope. Both
  ends must be of the label and the scope of the edge. The `REPLACES`
  of notes and other mirrors are not checked.
- A `REPLACES` counts only when its new version is current. An older
  step of a chain says nothing of the memory now.
- The rule of each label asks for a likeness of at least 0.5 for
  `ENDS`, 0.4 for `REPLACES` and 0.5 for `CONTRADICTS`. The conflict
  check ranks at 0.55 a query with no date, and two stored facts both
  carry one, so the rule leaves a margin. A new version of a fact can
  change its object a lot, so `REPLACES` asks for less. A call can set
  one `threshold` for all three, from 0.2 to 0.9.
- An edge whose end has no vector, or a vector that is empty, not
  finite or not of the size of the store, is counted in `unchecked` and
  never flagged. Polygraph scores a zero vector as 0, which would flag
  the edge for no reason.
- The kernel `littleguy_core::explore::audit_flag` decides each flag in
  thousandths, after Polygraph. Its rounding is never looser than the
  engine.
- An edge whose ended entry came back to its block later, with or
  without a date and the outside tag, is no flag: its mistake is fixed.
  It stays fixed when the entry ends again since, on purpose or by a
  right end. Two flags of one entry show once, the newest.
- A node that a clear retracts while Polygraph reads is skipped, not an
  error.
- The flags come newest first, by the time of the node that the edge
  starts at, up to the `limit`, with the count of the rest in `more`.
- An `ENDS` whose fact has itself been replaced since names the current
  fact that took its place, in `by`, along at most 8 `REPLACES`.
- A `REPLACES` names its `origin`: `pass` when the edit key starts with
  `consolidate:`, else `edit`.

### 2. Suggestions

The view changes nothing. A flag that one `memory` edit can fix carries
that edit in `suggest`, as the input of the `memory` tool, with `why`:

| Flag | `suggest` |
|---|---|
| `ENDS` | Add the ended entry again, with no date, to its block. |
| `REPLACES` of an edit | Add the old version again, beside the new one. |
| `REPLACES` of the pass | None: the pass keeps one fact per key. |
| A current fact of the same key | None: an add would replace it. |
| `CONTRADICTS` | None: no memory edit changes a finding. |
| An entry of a block that held writes do not guard | None. |

`duplicates` gets the same field. It suggests to remove the fact with
the outside tag when only one of the two has it, else the older. The
`memory` tool finds an entry by a part of its text. So when the text to
drop is part of another current entry of its block, the other fact of
the pair or any other, a remove would match both, and the view suggests
none. The view reads the current entries of each block to check it.

The assistant sends a suggestion with the `memory` tool, if it agrees.
The engine rules, the fact keys and the held writes apply to it as to
any edit of the tool. The conflict check runs on the facts of the pass
only, so a restore ends nothing. No view writes the store, and no view adds an approval of
its own.

### 3. A kernel and its proof

`audit_flag(score, threshold)` is `score < threshold`, in thousandths.
`formal/verus/src/explore.rs` proves that a score at the threshold is
never flagged, that a threshold of 0 flags nothing, and that a flag
stays a flag under a higher threshold.

### 4. No feature of its own

`audit` is part of `explore`, which now also turns on the
`semantic-diagnostics` feature of the plugin. It needs no copy, so it
does not need `explore-copy`.

## Consequences

- The assistant can find a fact that left the memory by mistake, and
  put it back with one `memory` call.
- A call reads each edge of the three labels once, and each node of
  the database once, through the scan of Polygraph. Its cost grows with
  the whole history, as a backup does.
- Polygraph stops the whole read when two vectors of one edge differ in
  size. The store never holds such a pair: the move to other dimensions
  takes every vector off, and the background fill writes vectors of the
  new size only. A call then fails with an error of the store and
  changes nothing.
- The answer can show an ended entry, as `to`. It is the point of the
  view.

## Alternatives

| Option | Verdict |
|---|---|
| Polygraph on a copy of the scopes | Rejected. It has no `k`, so the copy keeps no node out of its answer, and the build costs more than the read. |
| The view removes or restores the entry itself | Rejected. The `memory` tool is the one way to edit the memory, with its held writes. |
| A `RequiresLowSimilarity` rule on `CONTRADICTS` | Rejected. Two findings that dispute one point are alike by design. |
| Our own cosine over the edges, with no Polygraph | Rejected. Polygraph is the engine that the owner asked for, and its read is one call. |
