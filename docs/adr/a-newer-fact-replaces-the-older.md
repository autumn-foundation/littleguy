# ADR: A newer fact replaces the older

## Status

Accepted, 2026-12-10. It follows ADR `a-frozen-prefix-for-the-cache`. The
research behind it asks for memory facts that a newer fact overwrites, so
that the prompt holds no stale fact.

## Context

Each night the consolidation pass of the engine reads the new episodes and
asks the model for durable facts (ADR 0005). It adds each fact to the
`memory` block as `<subject> <relation> <object> [episodes: ...]`, with
`MemoryOp::Add`. The store skips an add only when the block holds the same
text.

So a fact that changes stays twice: "Mark lives in Paris" and, a month
later, "Mark lives in Rome". Both go into every model call. The assistant
reads both as true, and the block fills with stale facts until
ADR `memory-makes-room` evicts the oldest.

The engine joins the subject, the relation and the object with spaces. So
the entry does not say where the subject ends. Two facts cannot be matched
by subject and relation without that boundary. The pass prompt and the add
are in autumn-harvest-agent 0.11, and littleguy does not change the engine
(CLAUDE.md).

The AletheiaDB store is bitemporal. A replace writes a new version of the
entry, ends the old one and links them with `REPLACES` (ADR
`memory-writes-its-edges`). `recall` finds the old version, and `as_of`
reads the memory as it was. So a replace loses no history there.

## Decision

- **A fact has a key: its subject and its relation.** A model wrapper,
  `crate::facts::PassModel`, rewrites the reply of a pass: the subject and
  the relation end with ` |`, and no part holds another `|`. The engine
  then writes `Mark | lives in | Rome [episodes: ...]`. The key is the text
  up to the second `|`, compared with ASCII case folded
  (`littleguy_core::fact_key`).
- **The pass sees the current facts and the rule.** The wrapper loads the
  `memory` block and adds a text part after the episodes: each keyed fact
  of the block, oldest first, as a `<fact>` record, then the rule. The rule
  asks the model to reuse the exact subject and relation of a fact that
  changed, to put several objects of one relation in one fact, and not to
  repeat a fact that did not change. The facts can hold text from outside,
  so they go into the user message as records. The system prompt stays the
  exact `PASS_SYSTEM` of the engine.
- **A store wrapper turns the add into a replace.** `crate::facts::
  Superseding` wraps the memory store. An add of a keyed fact becomes
  `MemoryOp::Replace` of the current fact with the same key, when the old
  text is in exactly one entry of the block. Otherwise the add stays an
  add. The engine memoizes the outcome of each edit key, a refusal too, so
  the wrapper checks before it sends and never falls back after a refusal.
- **AletheiaDB keeps the older fact as history.** The replace goes through
  the bitemporal store: the old fact ends, the new one starts, and
  `REPLACES` links them. On each backend the record of ADR
  `memory-makes-room` keeps the old fact too, as `replaced_by` the new one.
- **The kernel is proved.** `formal/verus/src/fact_key.rs` proves that
  `key_len` finds the one place of the second bar, and that `same_key`
  holds exactly when the two folded keys are equal. The test
  `verus_mirror` keeps the Rust and the proof in step.
- **It is the cargo feature `fact-overwrite`**, on by default. A build
  without it writes facts as the engine does.

## Consequences

- A fact of the `memory` block is current. A fact that changed is in the
  history, not in the prompt.
- A fact that the pass wrote before this change has no bars. It has no
  key, so nothing replaces it, and the pass does not show it as known.
  It leaves the block as ADR `memory-makes-room` evicts it.
- The model decides what counts as the same subject and relation. A model
  that writes "lives in" once and "resides in" later keeps both facts.
  The rule asks for the exact words, and the known facts show them.
- The assistant may add a fact itself with the `memory` tool. Its text has
  no `[episodes: ...]`, so the wrapper treats it as a note, not a fact.
- The reflection of ADR 0030 reads the record of the pass, so it hears
  the fact as an add, the way the pass sent it. It already counts what
  the pass sent, not what changed.
- The known facts make each pass longer, by the size of the keyed facts of
  the block. The block has a size limit, so the cost has one too.
- The test `a_later_pass_replaces_a_fact_that_changed` runs the real
  engine: a second pass replaces Paris with Rome, and the record keeps
  Paris. The test `aletheia_keeps_the_older_fact_as_history` shows that
  `recall` finds Paris as not current.
