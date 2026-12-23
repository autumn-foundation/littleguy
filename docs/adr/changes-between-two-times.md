# ADR: Changes between two times

## Status

Accepted, 2026-12-23. The `changes` view of
[ADR: explore through a copy](explore-through-a-copy.md), after
`themes`, `audit`, `related`, `drift` and `unlinked`. Roadmap entry
[changes-between-two-times](../roadmap/changes-between-two-times.md). It
amends [ADR: explore the memory](explore-the-memory.md) §1 and §3: this
view shows ended versions, each as the memory held it at one of the two
times.

## Context

The assistant cannot say what it learned this week, or what it forgot.
`recall` needs words to search by. `recall` with `as_of` gives one past
time, not the difference between two. `drift` follows one topic, by the
centre of its vectors. So "what is new since Monday?" has no answer.

The store has the answer. It keeps each version of a fact, note, idea,
goal, skill and script as a node, with `added_ms` and `ended_ms`. A new
version names the old one in `replaces`.

The plan named two engines of AletheiaDB for this view. Their source
shows that neither fits:

- `TemporalDiff` asks for the version of each node at a point where the
  valid time and the transaction time are both `T`. A copy cannot set the
  transaction time, so on a copy every node is newer than both times. On
  the store it reads every node and edge of the database. It gives a
  replaced fact as one new node and one node with a changed property,
  with no link between the two. It also takes the time of the write, not
  `added_ms`, so it gives no mark to the undated facts of an import.
- `NarrativeGenerator` tells the history of one node as debug text of
  each property, the vector included. A node of littleguy has no history
  of its own: a new version is a new node.

## Decision

### 1. The view

`explore` gets a `changes` view (`AletheiaStores::changes`). It takes
`since`, `until` and a `limit` of 1 to 20 rows for each list (10 by
default).

- A time is an RFC 3339 time or a date, in UTC as in `recall`. A date in
  `since` is the start of that day, and in `until` its end, so
  `since: 2026-12-01, until: 2026-12-01` is that whole day.
- `until` is now by default, and never later than now. `since` is 7 days
  before `until` by default.
- `since` must be before `until`, else the call is refused.

### 2. What it compares

The facts, notes, ideas, goals, skills and scripts of the scopes of the
caller. An episode is one op, and a finding or a page is research. None
of them is an entry that changes, so they stay out.

The view runs on the store, through no engine and with no copy. It reads
each node of the six kinds once, inside the store, and copies the text of
a node only when it came, went or passed.

### 3. The answer

| Field | What it holds |
|---|---|
| `added` | Entries that the memory held at `until` only |
| `ended` | Entries that it held at `since` only, with the time and, when the conflict check ended the fact, the fact that made it false (`ended_by`) |
| `changed` | One entry with two versions: `from` at `since`, `to` at `until` |
| `held_since`, `held_until` | How many entries it held at each time |
| `passed` | Versions that came and went between the two times |
| `undated` | Entries of `held_since` that may be newer: the move from `memory.db` recorded no add time for them |

A long note, plan, skill or script shows at most 400 characters. In
`added` and `ended` that is its start, as in `recall`. In `changed` both
versions show the part around their first difference, since two long
versions can share their start.

Each list is newest first, with the count past the limit in `more`.

### 4. What makes two versions one entry

In this order, and each version at most once:

1. The new version replaces the old one, through any versions that
   passed between them. So three edits of one fact are one change.
2. Both say the same words in the same block, or under the same name.
   This is an entry that went and came back.
3. Both are a note, an idea, a goal, a skill or a script of one name.

A pair with the same words is no change, and shows nowhere. The words of
a fact leave out its date and its episode list, because the
consolidation pass can date a fact again or cite one more episode. The
outside tag stays in: it says who wrote the fact.

### 5. A kernel and its proof

`littleguy_core::changes::fate` gives each entry one fate: stayed, came,
went, passed or absent. `formal/verus/src/changes.rs` proves it by the
as-of rule of `recall`:

- The fate says exactly at which of the two times the memory held the
  entry. No time between the two held an absent entry.
- An undated entry never came.
- An entry that stayed was held at each time between the two.
- The counts add up: `held_until` is `held_since`, plus what came, less
  what went.

### 6. The feature

The view is part of `explore-history`, as the plan says for the history
views. It adds no feature and no crate.

## Consequences

- The assistant can answer "what did you learn about me this week?" and
  "what did you drop since the first?", with the old words beside the
  new.
- An ended entry shows, with `current: false`. It is the point of the
  view, as it is for `audit`. The tool only reads, and keeps the
  `untrusted_input` label.
- A cleared entry does not show: a clear retracts its node.
- The first start on AletheiaDB mirrors each note, plan and skill at that
  time. A span that holds that start shows them all as added.
- The cost grows with the whole history of the six kinds, as `stale` and
  `drift` do for facts.

## Alternatives

| Option | Verdict |
|---|---|
| `TemporalDiff` on the store | Rejected, for the reasons above. |
| `TemporalDiff` on a copy written in two steps, one for each time | Rejected. The view must know both states to write them, and the engine then says what the view knew. |
| Two `recall` calls with `as_of` | Rejected. Each needs words and gives at most 50 hits, so the difference would be wrong. |
| A page for the owner | Left out. Issue #469 asks whether the owner uses the pages that exist. The owner asks the assistant instead. |
| Fold `changes` into `drift` | Rejected. `drift` needs a topic and vectors, and answers how far a topic moved. |
