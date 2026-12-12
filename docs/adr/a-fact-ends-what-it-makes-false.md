# ADR: A fact ends what it makes false

## Status

Proposed, 2026-12-12. It follows the research of Pillar 15 (long-term
agent memory), checked in the project file
`skills-research/verify-pillar-15-memory.md`. It extends ADR
`a-newer-fact-replaces-the-older`. Roadmap entry
[a-fact-ends-what-it-makes-false](../roadmap/a-fact-ends-what-it-makes-false.md).

## Context

ADR `a-newer-fact-replaces-the-older` keeps one current fact for each
subject and relation. "Mark | lives in | Rome" replaces "Mark | lives in |
Paris". That is the keyed revocation of TEPA (arXiv 2608.07429). On
TEPA's reversal streams, append-only memory scored 0.210, no memory 0.309,
and keyed revocation 0.950.

Two kinds of stale fact get past a key:

- **An implicit conflict.** A new fact makes an old fact false with no
  shared key. "Mark | lives in | Rome" leaves "Mark | goes to the gym in |
  the 11th arrondissement" current. STALE (arXiv 2605.06527) calls this
  premise resistance. The best of nine models answered 30.0% of the first
  type and 14.0% of the second. A memory that updated its state on each
  conflict (CUPMem) answered 78.0% and 75.0%.
- **Key noise.** The model picks the key. "lives in" once and "resides in"
  later keep both facts. TEPA falls from 0.950 to 0.777 at 20% key noise.

Two more gaps:

- **No date in the prompt.** The engine renders each entry as `- <text>`.
  A fact names its episodes, not a date. The model cannot tell which of
  two facts is newer. Sun and He (arXiv 2608.01619) gain 5.0 points
  (95% CI [+2.9, +7.2]) when an audit checks provenance and chronology.
- **An entry of the `memory` tool has no key**, so nothing ever ends it.

Sun and He also show the cost of a check that runs on every turn: a full
rewrite pass changed 80% of the answers that had no conflict. A pass that
repaired only when it found a conflict changed 3%, at 0.723 against 0.736.

## Decision

- **Each entry has its date.** `Superseding` adds ` (YYYY-MM-DD)` to the
  text of each add and replace of the `memory` and the `user` block: the
  day of the write, in the zone of `[memory] timezone` (ADR 0065). The
  key of a fact ends at its second `|`, so the date never changes a key.
  The model reads the date in each entry and copies it with the entry
  when it edits one.
- **The pass ends what a new fact makes false.** After the engine writes
  the facts of a pass, a check runs for each fact that the pass added or
  replaced:
  1. It finds the five current entries of the `memory` and the `user`
     block closest to the new fact, with another key or no key. AletheiaDB
     ranks by meaning. SQLite ranks by words, as `read_note` does.
  2. It keeps only the entries over a similarity floor (`[memory]
     conflict_floor`, 0.55 by default for meaning). With none left, the
     check makes no model call. This is the repair-only gate.
  3. One model call reads the new fact and the candidates, as records in
     the user message, never in the system prompt. It answers with the
     ids of the candidates that the new fact makes false, or none.
  4. Each named entry ends with a remove. On AletheiaDB, its node gets an
     `ENDS` edge from the new fact and `ended_by` = the new fact, in the
     same transaction. `recall` shows it as not current, and `as_of`
     still finds it. The record of ADR `memory-makes-room` keeps it as
     `ended_by` the new fact on each backend.
- **A new fact with the outside mark ends nothing.** A fact that ADR
  `outside-text-is-held-apart` holds never reaches the check. With
  `[memory] outside = "tag"`, a tagged fact can only propose an end: the
  end waits for the owner as a held remove. So a page cannot end a true
  fact.
- **A check is bounded.** At most `[memory] conflict_checks` facts each
  pass (20 by default), newest first. The rest wait for the next pass. A
  model error leaves every entry as it is and logs once. The next pass
  checks only its own new facts.
- **It is background work.** The check runs inside the consolidation
  tick, which holds the Sprite (ADR `background-work-holds-the-sprite`).
  It takes the store write lock once for each remove, never across a
  model call. So a check never blocks a read or a write of memory.
- **The reflection and the brief say what ended.** The record of the pass
  lists each end, with the new fact. The brief says "2 facts ended: ...".
  `memory_ended` lists the ends of the last 30 days. `memory_restore`
  writes an ended entry again as a new version, so an end that was wrong
  costs one tap. CLI: `lg memory ended`, `lg memory restore <id>`.
- **The key rule widens.** The rule of the pass (`facts::RULE`) adds one
  sentence: "When a known fact means the same as the new one with other
  words, reuse the words of the known fact." The check also ends a fact
  whose key is a paraphrase, since it means the same and differs.
- **The kernel is proved.** `formal/verus/src/conflict_gate.rs` proves the
  gate: no model call without a candidate over the floor, no end of an
  entry from a fact with the outside mark, and at most `conflict_checks`
  checks each pass.
- **It is the cargo feature `fact-conflicts`**, on by default. It needs
  `fact-overwrite`. A build without it writes facts as ADR
  `a-newer-fact-replaces-the-older` does.

## Consequences

- An old fact that a new fact makes false leaves the prompt at the next
  pass. It stays in the history.
- Each fact in the prompt shows its date. The block grows by 13
  characters for each entry. ADR `memory-makes-room` counts them.
- A wrong end costs the owner a tap on Restore. The brief names each end,
  so a wrong one is seen within a day.
- The check costs one small model call for each new fact with a near
  candidate, and none for the rest. With `[model] batch = "unattended"`,
  the calls go by batch with the pass.
- The test plan:
  - A scripted model: a fact with no candidate over the floor makes no
    call; a named candidate ends; an unnamed candidate stays; a fact with
    the outside mark ends nothing; the 21st fact waits for the next pass.
  - The real engine: two passes. The second learns "Mark lives in Rome",
    and the gym in Paris ends. `recall` finds the gym as not current, and
    `as_of` before the pass finds it current.
  - A live check before the feature ships: 30 implicit-conflict cases in
    the shape of STALE, written for this test, on the default model. The
    PR reports the ends that were right, wrong and missed. CI does not
    run it, since it needs a real model.
- Alternatives that we did not use:
  - A check of every pair of facts each night. The cost grows with the
    square of the block, and Sun and He show that a check with no gate
    rewrites what it should not.
  - Let the assistant end facts with the `memory` tool alone. It can do
    that today, and STALE shows that models rarely do.
