# ⛏️ Prospect pre-registration: do the default lines of `skill_overlap` tell a variant from a distinct skill?

NON-PRODUCTION. NEVER MERGE. Written 2026-12-21, before any score was computed.

## Question (falsifiable)

ADR `skills-consolidate-before-accept` says "The thresholds are guesses".
On drafts that use littleguy's own tool catalog (about 27 tools, one tool
per family, so distinct procedures share tools), does the shipped score
`littleguy_core::skill_overlap::overlap` with the shipped defaults
(`distinct_below = 600`, `cluster_at = 450`, single link, `cluster_min = 3`)
(a) mark trace-specific variants of one procedure as variants and leave
distinct procedures apart, and (b) cluster a 39-skill library by procedure
without chaining two procedures into one merge? It can come back no.

## Decision it feeds

Decider: Mark. Decision: keep the shipped defaults of
`[skills.consolidate]`, or retune them (or the score) in a follow-up PR.
Yes: the defaults stay and the "guesses" line can cite this assay. No: a
follow-up issue names the measured failure and the line the data supports.

## Riskiest assumption, tested first

That shared generic tools (`note`, `read_file`, `web_fetch`, `mail_read`)
and the always-present trace calls (`propose_skill`, `list_plans`,
`recall`, `load_skill`) do not lift distinct procedures over the lines.

## Apparatus (fixed now)

- Corpus: `families.json`, 13 procedures from the README's own use cases,
  committed with this file. Sibling groups (procedures that share a tool
  core) are named there in advance as the worst-case stratum.
- Variants: for each seed, 10 variants per family. A variant applies k
  edits, k uniform in {1, 2}, to the canonical steps, each edit uniform
  among: drop a step (only if 3 or more steps remain), insert a step with
  one tool uniform from the catalog at a uniform position, duplicate a step
  next to itself, swap two adjacent steps, add one catalog tool to a
  uniform step (up to 8 tools a step).
- Trace of a variant: `list_plans` with p = 0.5, `recall` p = 0.5,
  `load_skill` p = 0.3, then each step tool called 1 or 2 times (uniform),
  then `propose_skill`.
- RNG: xorshift64* seeded with the seed number; seeds 1 to 50.
- The score is the shipped function, called from an example in
  `littleguy-core` on this branch. Nothing of it is copied.

## Measures

Pairs: all pairs of the 130 variants of a seed. Same family = variant pair
(585 a seed), other family = distinct pair (7,800 a seed), of which pairs
inside a sibling group = sibling pairs.

1. Variant recall = share of variant pairs scoring >= 600.
2. False-variant rate = share of distinct pairs scoring >= 600.
3. Sibling false-variant rate = share of sibling pairs scoring >= 600.
4. Libraries: per seed, the first 3 variants of each family (39 skills).
   Single-link clusters at 450. Mixed library = a library with a cluster
   of 3 or more members that holds 2 or more families. Also the adjusted
   Rand index against the family labels.

Primary arm: traces on both sides. Secondary arm (reported, not gating):
no traces (owner and shared skills). Control: the Jaccard part alone
(tool sets of the steps) at the same lines, same pairs.

## Lines (do not move)

Pass (keep the defaults), primary arm, pooled over 50 seeds, all of:
recall >= 0.80; false-variant rate <= 0.05; sibling false-variant rate
<= 0.15; mixed libraries <= 5 of 50; mean ARI >= 0.80.

Kill (the defaults are wrong for this catalog), any of: recall < 0.60;
false-variant rate > 0.10; sibling false-variant rate > 0.30; mixed
libraries > 15 of 50; mean ARI < 0.60.

Otherwise undetermined. A sweep of lines 300 to 900 is printed as
information only; it never changes the verdict.

## Conditions, box, budget, containment

Rust 1.99.1 pinned, `cargo run --release -p littleguy-core --example
assay_skill_overlap`. Deterministic, so one run per seed is every run.
Time box: this session (one day). Budget: no model call, $0. Branch
`claude/project-thread-xzflqf`, no PR, no real owner data.

## Prior art checked

No issue or PR names `distinct_below` or a calibration (GitHub search,
2026-12-21: only #309 and #329, the builds). The ADR's own proposed
first experiment needs an agent's real kept skills and route evals, which
are owner data; this assay is the synthetic, owner-free step before it.
The cited papers (SKILL-DISCO, arXiv 2601.04748) give no tool-LCS line.
Project memory: no earlier Prospect assay on skills.

## Stubs

Synthetic procedures written by the assayer, not an agent's drafts; a
mechanical edit model, not a model that drafts; a fixed trace noise
model; the catalog list hand-copied from the README and code.
