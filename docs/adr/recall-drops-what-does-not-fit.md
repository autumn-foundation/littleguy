# ADR: Recall drops what does not fit

## Status

Accepted, 2026-12-12, and built. The `gate_log` keeps one row per gated
hit: kind `memory`, the hit kind as its name, the fit, and whether the
gate kept it. So the `loads` view shows the keep rate of each hit kind
under each recall fingerprint.

Proposed 2026-12-12. Mark's research littleguys sent Pillar 14 (RAG,
noisy retrieval, knowledge conflicts, citations). This ADR takes the
retrieval half. ADR `a-finding-quotes-its-source` takes the citation
half. The checked claims are in the project file
`skills-research/verify-pillar-14.md`. It follows ADR 0047 (memory on
AletheiaDB) and ADR `a-gate-picks-the-context`, whose table names
`recall` hits as a later consumer of the gate.

## Context

`recall` searches the AletheiaDB store by meaning and returns the
closest hits, best first. It asks for 8 hits by default (`DEFAULT_LIMIT`)
and at most `MAX_RECALL`. It keeps every hit that the vector index
returns, however far it is. The default embedder hashes words into 256
dimensions, so a hit can share words and nothing else.

The memory snapshot is not a retrieval. It holds the whole `memory` and
`user` blocks, and ADR `the-memory-snapshot-follows-the-message` places
it. This ADR does not change it.

The verified findings:

- **Volume and noise hurt more than place.** Gabín et al. (arXiv
  2605.27105, SIGIR '26) find no clean U-curve on current open models.
  With reranking, k of 5 or 10 scores best. Past k = 50 the curves meet.
- **Best last helps only at large k on multi-hop questions.** The same
  study finds that the reverse order (best passage nearest the question)
  helps on HotpotQA as k grows past 10. On NQ the order makes no
  difference. Larger models show almost none.
- **Irrelevant passages hurt.** URAG (arXiv 2603.19281) adds 10
  irrelevant documents to 10 retrieved ones. Accuracy on two of three
  sets falls by up to 60 points (LCA, 82 test items) and 29 points
  (DialFact). One set does not move.
- **A filter helps relevance and can hurt conflicts.** In CUB (arXiv
  2505.16518), a multi-agent filter lifts GPT-4.1 on irrelevant NQ
  contexts from 52.2% to 76.0%. The same filter drops it on conflicting
  NQ contexts from 54.2% to 45.7%. So a filter must drop only what does
  not fit, and never a hit because it disagrees.

## Decision

- **Keep k and the order.** `DEFAULT_LIMIT` stays 8, inside the range
  that scores best. The hits stay best first. The evidence for best last
  is at k of 10 or more on multi-hop questions, and a recall rarely asks
  for that many. Each hit carries its `score`, so the model can read the
  rank either way.
- **An optional floor.** `[memory] recall_floor` drops each hit whose
  similarity is under it. It has no default, because a score of the
  hashing embedder and a score of a model embedder do not compare. With
  no value, no hit drops on its score.
- **A gate kind for recall.** `[gate] kinds` takes `recall`. With it, the
  recall tool asks the gate one question for each hit that passed the
  floor: "Would this memory help with `<query>`?" The state is the recall
  query, since the tool runs inside the op and the model wrote the query
  for this need. The gate keeps a hit by the rules of `gate::pick`: over
  `threshold`, or inside the first `at_least`. `max` does not apply,
  since the call already named its limit.
- **Relevance only.** The question asks whether a hit fits the need. It
  never asks whether a hit agrees with anything. So a fact that
  contradicts another fact still reaches the model, and the CUB loss on
  conflicts has no path here.
- **The reply says what dropped.** The reply gains `dropped`, with the
  count under the floor and the count the gate refused. A hit that the
  gate kept carries its gate probability as `fit`. The model then knows
  that the search found more, and can ask again with other words.
- **A failed gate keeps every hit.** As in ADR `a-gate-picks-the-context`,
  a gate that fails or runs past `timeout_ms` filters nothing. The reply
  says `gate: "skipped"`.
- **The owner's recall is the same search.** ADR 0061 gives the owner the
  tool's search, so the owner's `recall` request reads the same floor and
  gate. The page shows the dropped counts.
- **The gate log counts recall.** `gate_log` records one row per recall
  call with the counts offered, dropped by the floor and dropped by the
  gate, under the routing fingerprint. The `loads` view gains a recall
  row. A change of floor or gate then starts a new measure.
- **Trust fields are not ours.** The memory-hardening work (Pillar 15,
  littleguy#299) adds `held` to each hit. This ADR does not drop a hit on
  it. A later change that does reads that field.

## Consequences

- A recall with no `[memory] recall_floor` and no `recall` gate kind
  answers byte for byte as before.
- A gated recall costs one gate request of up to 8 questions. The Jev
  gate answers in one round trip. The `words` gate needs no network.
- An untrusted hit text goes into a gate question. The gate only keeps
  or drops a hit that the search found. So a hit that tells the gate to
  keep it can at worst stay, which is the behavior with no gate.
- A gate that drops a needed hit costs a recall. `at_least` bounds the
  loss, and `dropped` tells the model to search again.

## Tests

- A recall with neither setting returns the same reply as before.
- A floor drops each hit under it and counts them in `dropped`.
- A gate with a fixed answer keeps the hits over `threshold`, and the
  first `at_least` hits whatever their answer.
- A gate that fails returns every hit and `gate: "skipped"`.
- A hit that contradicts a kept hit but fits the query stays (a words
  gate test with two facts on one subject).
- `gate_log` holds one recall row per call with the three counts.
