# ADR: A finding quotes its source

## Status

Accepted, 2026-12-12, and built. The house prompt gains one bullet, not
a paragraph. A quote has at least 3 words, so a quote of one common word
proves no copy. A finding with no quote, such as "not in the source" or
one kept before this change, is `unchecked` with no judge call.

Proposed 2026-12-12. Mark's research littleguys sent Pillar 14 (RAG,
noisy retrieval, knowledge conflicts, citations). This ADR takes the
citation half. ADR `recall-drops-what-does-not-fit` takes the retrieval
half. The checked claims are in the project file
`skills-research/verify-pillar-14.md`. It follows ADR 0044 (the research
tool) and ADR 0050 option C (findings and pages in AletheiaDB).

## Context

A `sweep` runs one read-only source run per item. The source run answers
"in a few plain sentences". The `answered` scorer accepts any non-empty
answer, and a row keeps at most 512 bytes of it. After the op, the daemon
keeps each accepted row as a `Finding` node, and the first window of each
`web_fetch` as a `Page` node, with a `FROM` edge when the source is the
URL of a kept page. Nothing checks that an answer says what its source
says. Later, `recall` hands the finding back with no sign of how well it
was grounded.

The verified findings:

- **A quote proves copy, not support.** Zhang et al. (arXiv 2609.15964)
  ask 14 models to back each clinical claim with a verbatim quote.
  claude-opus-5 attaches a verbatim quote to 98.0% of its claims, but the
  quotes fully support only 37.1%. Almost all of the gap is partial
  support: the claim adds a detail that the quote does not hold. A search
  of the same sections for a better quote lifts Opus 5 to 85.1%.
- **A cheap judge checks support as well as a costly one.** Leung et al.
  (arXiv 2607.08700) score 8 judges on 624 claim-source pairs. On factual
  support the judges are statistically indistinguishable (F1 0.649 to
  0.750, overlapping confidence intervals). They differ in false negative
  rate (18.3% to 47.0%).
- **Citations can be decorative.** van Dort and Heuss (arXiv 2606.28358)
  find that the mechanism that attaches a citation is apart from the one
  that uses the source. So a citation alone is no evidence of use.
- **Conflict decomposition helps under conflict and costs on clean
  context.** Chen et al. (arXiv 2605.14473) decompose a conflict into the
  contextual answer, the prior answer and the conflicting premise (CDD).
  On adversarial Epi-Scale records Gemini rises from 63.0% to 78.1%. On
  clean records it falls from 84.9% to 67.2%, and on the mix the two tie.
  So decompose only when sources disagree.

## Decision

- **One claim, one quote.** The source run answers with its claim, then
  one verbatim quote from the source on its own line, `> ...`, at most
  240 characters. The whole row still fits the 512 bytes of the engine.
  The system prompt says so, and says to answer "not in the source" with
  no quote when the source does not answer.
- **The `grounded` scorer checks the copy.** It replaces `answered` for
  the research kind. A row passes when its answer holds a quote that
  occurs in a tool result of the same source run, or when it says "not
  in the source". The match folds runs of white space and typographic
  quotes and dashes, nothing else. The scorer calls no model, as ADR 0044
  requires of a research scorer. A failed row is not `ok`, so the
  assistant sees it as failed and the daemon keeps no finding.
- **The daemon checks the support.** After each op, for each new finding,
  a judge reads the claim and the quote and answers one of `full`,
  `partial`, `none` or `contradicted`, with the missing detail for
  `partial`. This is the rubric of 2609.15964. The finding keeps
  `quote`, `support` and `missing`. A judge that fails leaves
  `support: "unchecked"`.
- **A partial finding gets one more look.** When the finding has a `FROM`
  page, the judge reads the kept page window and may name a better quote.
  The daemon keeps it only when it passes the same copy check. Then the
  judge checks it again. This is the re-search step that lifts 37.1% to
  85.1% in the paper.
- **Disagreement is marked, not resolved.** In the same pass, one judge
  request reads the findings of one sweep call that share its instruction
  and names each pair that contradicts. Each such pair gets a
  `CONTRADICTS` edge, and each finding of a pair gets `disputed: true`.
  The judge never picks a winner. A request that fails, or an answer
  with no `pairs` array, leaves the findings of the call ungraded, so the
  next pass asks again (issue #328).
- **The judge is cheap and the owner's.** `[research] judge` names the
  model. With no value it is the model of the research kind. `[research]
  support = false` turns the support pass and the conflict pass off. Both
  are on when `[research]` is on. ADR 0034 holds: no new cap.
- **Background work holds the Sprite.** The support pass runs after the
  op through `sprite_task::while_busy`, as every background task does
  (littleguy#289).
- **Recall shows the grade.** A finding hit of `recall` and `connect`
  carries `quote`, `support`, and `disputed` when set. A hit with `none`
  or `contradicted` support still shows, so the model sees the failure.
  The owner's `recall` hit carries the same fields, and `lg recall` shows
  the grade before the text (issue #328).
- **Decompose on disagreement only.** The house prompt gains one
  paragraph: when two rows of a sweep, or two recalled findings, disagree
  on a fact, write out what each source says, what you held before, and
  the one premise they disagree on, then answer. With no disagreement,
  answer as before. A clean sweep then pays nothing.

## Consequences

- A source run writes a few more tokens per row. A row with no verbatim
  quote now fails where it passed before. The assistant sees fewer, more
  trustworthy rows.
- Each new finding costs one judge call, and each partial one with a kept
  page costs up to two more. Each sweep of two or more findings costs one
  conflict call. The owner turns both off with `support = false`.
- In the op of the sweep, the assistant sees the copy check only: the
  engine row carries `ok` and no verdict text. The support grade reaches
  the assistant through `recall` in a later op. An engine issue asks for
  the verdict reason on `SweepToolRow`. Once a release has it, the support
  check can move into the sweep.
- The prompt line on disagreement relies on the model to notice it.
  Prompt-only conflict triage is weak (arXiv 2608.27661: 0.31 to 0.82
  accuracy). The `disputed` mark is the reliable signal, so a later op
  reads it from recall.
- The house prompt changes, so Tier 0 misses the cache once at the
  upgrade.

## Tests

- The scorer passes a row whose quote occurs in a tool result with other
  white space, and fails one whose quote occurs nowhere.
- The scorer passes "not in the source" with no quote.
- A row of 512 bytes with a claim and a 240-character quote parses into
  a finding with both.
- With a judge that answers `partial` and a kept page that holds a better
  quote, the finding ends with the new quote and `full`. With a better
  quote that is not in the page, it keeps the old one.
- Two findings that the judge names as a contradiction get the edge and
  `disputed`.
- A failed judge leaves `unchecked` and writes no edge.
- `support = false` makes no judge call.
- A recall of a finding shows `quote` and `support`.
