# ⛏️ Prospect: do the default lines of `skill_overlap` tell a variant from a distinct skill? (kill: 50 of 50 libraries chain procedures at `cluster_at = 450` vs a kill line of 15)

NON-PRODUCTION. NEVER MERGE. 2026-12-21.

## 🎯 Question

On littleguy's own tool catalog, do the shipped defaults of
`[skills.consolidate]` (`distinct_below = 600`, `cluster_at = 450`,
single link, `cluster_min = 3`) with the shipped `skill_overlap` score
mark trace-specific variants as variants, keep distinct procedures apart,
and cluster a 39-skill library by procedure? Decider: Mark. Decision: keep
the defaults, or retune them (or the score) in a follow-up.

## ⚖️ Pre-registration

`PREREGISTRATION.md` and `families.json`, commit `4b759d19` (pushed
2026-12-21 09:08 UTC), before the apparatus existed and before any score.
Pass needs all of: recall >= 0.80, false-variant <= 0.05, sibling
false-variant <= 0.15, mixed libraries <= 5 of 50, mean ARI >= 0.80. Kill
on any of: recall < 0.60, false-variant > 0.10, sibling false-variant >
0.30, mixed libraries > 15 of 50, mean ARI < 0.60.

## 🔍 Prior art

The ADR says "The thresholds are guesses" and proposes a first
experiment on an agent's real kept skills (owner data). No issue or PR
calibrates them (search for `distinct_below`: only #309 and #329, the
builds). The cited papers give no tool-LCS line.

## 🧪 Apparatus

`crates/littleguy-core/examples/assay_skill_overlap.rs` on this branch:
13 procedures from the README's use cases, 10 mechanical variants each per
seed (1 or 2 edits: drop, insert a catalog tool, duplicate, swap, add a
tool to a step), a trace noise model (`list_plans`, `recall`,
`load_skill`, 1 or 2 calls a tool, `propose_skill`), 50 seeds. It calls
the shipped `overlap` and `clusters`; nothing is copied.

Stubs: procedures written by the assayer, not drafted by an agent; a
mechanical edit model, not a model; a fixed trace noise model; the catalog
hand-copied (27 tools). The labels are by construction (same procedure =
variant).

## 📊 Assay

Deterministic, so the 50 seeds are every run. Pooled: 29,250 variant
pairs, 390,000 distinct pairs, 2,500 libraries per arm and score. Full
output in `run.txt`.

Primary arm (traces), shipped score, at the registered lines:

| Measure | Line | Measured | Pass | Kill |
|---|---|---|---|---|
| Variant recall | 600 | 0.759 | >= 0.80 | < 0.60 |
| False-variant rate | 600 | 0.0002 | <= 0.05 | > 0.10 |
| Sibling false-variant rate | 600 | 0.0016 | <= 0.15 | > 0.30 |
| Mixed libraries | 450 | **50 / 50** | <= 5 | **> 15** |
| Mean ARI | 450 | 0.653 | >= 0.80 | < 0.60 |

Secondary arm (no traces): recall 0.782, false-variant 0.0001, mixed
50 / 50, ARI 0.658. Same verdict.

Control (Jaccard of step tools alone, same pairs): at 600 recall 0.862,
false-variant 0.0005; at 450 mixed 42 / 50, ARI 0.816. The control does
not lose to the shipped score on this corpus: the LCS and trace parts buy
no measurable separation here.

Why it fails: at 450 only 0.76% of distinct pairs link, but a library of
39 skills has about 700 distinct pairs, so about 5 cross links a library,
and single link joins every one. The mixes are not only sibling groups:
seed 1 joins `page-to-note` with `watch-deploy`, seed 3 `explain-code`
with `page-to-note`. Each such cluster has 3 or more kept skills, so it
queues a merge of two different procedures.

Information only (it does not move the verdict): on this corpus,
`cluster_at` 650 gives 1 / 50 mixed libraries and ARI 0.80, and the
variant gate at 550 gives recall 0.88 at a false-variant rate of 0.0009.
The data points to a cluster line above the variant line, the reverse of
the shipped order.

## 🏁 Verdict

**Kill** for `cluster_at = 450`: 50 of 50 libraries chain two procedures
into one merge, against a kill line of 15. The variant gate at 600 is
**undetermined** (recall 0.759 between 0.60 and 0.80, with a clean
false-variant rate), and the pass needed all five lines. The defaults
should not stand as shipped. A retune needs its own pre-registration
(new lines, ideally on real drafts from the fake-model harness), not a
pick from this sweep.

## 🔬 Reproduce

    git checkout 4b759d19  # pre-registration
    git checkout claude/project-thread-xzflqf
    cargo run --release -p littleguy-core --example assay_skill_overlap

Rust 1.99.1. Output md5 `53793a42280f1ac0f2b715b8ee54ede7`.
