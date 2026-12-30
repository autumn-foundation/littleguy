# ADR: A fact ends what it makes false

## Status

Accepted, 2026-12-12. It follows the research of Pillar 15 (long-term
agent memory), checked in the project file
`skills-research/verify-pillar-15-memory.md`. It extends ADR
`a-newer-fact-replaces-the-older`. Roadmap entry
[a-fact-ends-what-it-makes-false](../roadmap/a-fact-ends-what-it-makes-false.md).

Built, 2026-12-12. The build changes these points of the decision below:

- The backlog (`fact_checks`) and the record of each end (`fact_ends`)
  live in `memory.db` on both backends, beside the held list. No `Fact`
  node carries `unchecked`.
- On AletheiaDB the `ENDS` edge and `ended_by` come in a second write,
  right after the remove. The ended node keeps its id, so the link always
  finds it. A failed link only logs: the end and its record stand.
- SQLite ranks by shared words: the share of the words of the shorter
  entry, three letters or more, that the other holds too. The same floor
  applies, so SQLite finds fewer candidates than meaning does.
- The floor of 0.55 is for a model embedder. The local hashing embedder
  scores shared words, and a changed fact often scores 0.4 to 0.5 there. So
  the check finds few candidates at the default floor. `lg.toml.example`
  names a lower floor for that embedder (issue 332).
- A batch runs beside the daemon loop, once for each pass: when the
  newest fact of the backlog is newer than the last batch and has rested
  30 seconds. It holds the Sprite while it runs.
- The brief and `memory_ended` name each end. The reflection record does
  not list them yet: a follow-up.
- The live check of 30 cases in the shape of STALE needs a real model
  key, and this build ran none. It runs before the next release.

Changed, 2026-12-23 (issue 331). A restore keeps the rule of one current
fact for each key, and hides nothing:

- The restored entry keeps the date that it had. So it never looks as new
  as the fact that ended it.
- When a newer fact has the subject and the relation of the restored fact,
  the restore replaces it and records its end in the same transaction as
  the restore. `memory_ended` and the brief list that end, and a restore of
  it swaps the two back. Before, the newer fact left with no end on the
  record.
- Two designs lost. With both facts in the block, the prompt says two
  things, and the next pass replaces only one of them. A refusal leaves the
  owner no way to say that the older fact is the true one.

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
  day of the write, in the zone of `[memory] timezone` (ADR 0065). In a
  fact, the date goes before ` [episodes: ...]`, after the object:
  `Mark | lives in | Rome (2026-12-11) [episodes: ...]`. So the entry
  still ends with `]`, and `fact_key::is_fact` still knows it. An entry
  with no episode list takes the date at its end. The key of a fact ends
  at its second `|`, so the date never changes a key. A test checks that
  a dated fact is a fact, keeps its key, and shows in the known facts of
  the next pass. The model reads the date in each entry and copies it
  with the old entry when it selects one to edit. New text has no stamp
  yet. A date in it can be a deadline, even if it matches the day of the
  write. Add the stamp without removing any text. Reading the entry back
  without its stamp must give the original text.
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
  `[memory] outside = "tag"`, a tagged fact can only propose an end, by
  either path: the cross-key end of this check, and the same-key replace
  of `Superseding`. A tagged fact whose key matches a clean fact does not
  replace it. The tagged fact goes into the block beside the clean one,
  and the replace waits for the owner as a held replace. A tagged fact
  may replace another tagged fact, since neither came from the owner. So
  a page cannot end a true fact under any policy.
- **A check is bounded, and nothing is skipped.** Each fact that a pass
  adds or replaces goes into a backlog: the property `unchecked` on its
  `Fact` node, or a row of `fact_checks` in `memory.db` on SQLite. Each
  pass checks at most `[memory] conflict_checks` facts of the backlog (20
  by default), oldest first, and clears the mark of each fact that it
  checked. The rest wait for the next pass. A fact that a later edit
  ended leaves the backlog unchecked. A model error leaves every entry
  and the backlog as they are, and logs once, so the next pass tries the
  same facts again. Three errors in a row on one fact clear its mark and
  log the fact, so one bad fact never stops the backlog.
- **It is background work.** The check runs inside the consolidation
  tick, which holds the Sprite (ADR `background-work-holds-the-sprite`).
  It takes the store write lock once for each remove, never across a
  model call. So a check never blocks a read or a write of memory.
- **The reflection and the brief say what ended.** The record of the pass
  lists each end, with the new fact. The brief says "2 facts ended: ...".
  `memory_ended` lists the ends of the last 30 days. `memory_restore`
  writes an ended entry again as a new version, with the date it had, so
  an end that was wrong costs one tap. A restore saves its block state before the apply, as a
  keep does (issue 315).
  CLI: `lg memory ended`, `lg memory restore <id>`.
- **The key rule widens.** The rule of the pass (`facts::RULE`) adds one
  sentence: "When a known fact means the same as the new one with other
  words, reuse the words of the known fact." The check also ends a fact
  whose key is a paraphrase, since it means the same and differs.
- **The kernel is proved.** `formal/verus/src/conflict_gate.rs` proves the
  gate: no model call without a candidate over the floor, no end or
  replace of a clean entry from a fact with the outside mark, at most
  `conflict_checks` checks each pass, and each fact in the backlog is
  checked or logged within a bounded number of passes.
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
    the outside mark ends nothing; a tagged fact with the key of a clean
    fact goes in beside it and holds the replace; the 21st fact stays in
    the backlog, and the next pass checks it.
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
