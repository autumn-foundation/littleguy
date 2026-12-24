# ADR: A trial says whether it loaded the skill

## Status

Accepted, 2026-12-24. The architect agent of the fleet proposed it, and
Mark asked for it. It adds to ADR `a-skill-proves-its-gain`. zerg shows it
in its panel of trials (zerg ADR `skills-show-their-trials`).

## Context

An eval run compares trials with a skill and trials without it. A trial
keeps its score, status, rounds, tokens and time. So a tie of 500 and 500
looks the same in two cases that need opposite repairs:

- No trial asked for the skill. Then its description is at fault.
- Both arms loaded their version of it. Then its text is at fault.

Two papers measure the load apart from the score. In acumen (arXiv
2612.27552), agents loaded an unoptimized skill in 45% of runs and an
optimized one in 85%. A study of three skill libraries (arXiv 2612.26833)
made routing stronger, and the agents behaved differently with no
significant gain in solved tasks. So a load and a gain are two questions.
We have no number for our own fleet.

The gate log counts the arguments of `load_skill` calls. It does not read
their results, so it counts a refused call as a load.

## Decision

**Each trial of a draft or of a kept skill keeps one word about the
measured skill.** The word is a diagnostic. No score, verdict, routing or
retry reads it, and every trial stays in the comparison.

| Word | Meaning |
|---|---|
| `succeeded` | A `load_skill` call named the skill, and its own activity gave the text. |
| `requested` | A call named the skill, but no call certainly gave the text. |
| `not_seen` | The history holds no call that named it. |
| none | Nobody knows. |

- **The runner reads it after the trial ends.** `Process::trial` reads the
  history of the private database of the trial, beside the read of the
  cost ledger. It uses the reader of the trajectory. The trial never
  learns the name of the target, and it writes no file for this.
- **A success needs proof.** The call id must have one call and one result
  in the same turn. A provider can use one id again. The result must come
  from the activity, with no error. A result that only a window or a
  transcript holds does not say whether it was an error.
- **Any doubt about the op gives none.** That holds for a trial that
  failed, a database that does not read, a database with no assistant or
  more than one, and an op of another message. It also holds for a build
  without the `trajectory` feature. A failed read logs a warning. It
  leaves the trial and the verdict as they are.
- **The other runs have no target.** An edit of the metaskill, a
  comparison of the modes and a lesson measure no single skill.
- **The time of a trial ends when its process ends.** The reads after it
  do not count, so the diagnostic does not move the numbers that it
  explains.

The store keeps the word in the nullable column `skill_trials.skill_load`.
The protocol sends it as the optional field `skill_load` of a trial. An
old row, an old peer and an unknown word make no claim.

## The cost

The read was measured on an unoptimized test build, after one op of a
scripted model:

| Tool rounds | Result of each round | Database | Read, median of 5 |
|---|---|---|---|
| 20 | 2 KB | 1.4 MB | 13 ms |
| 20 | 16 KB | 5.0 MB | 34 ms |
| 100 | 8 KB | 12 MB | 65 ms |

The default bound of a trial is 20 rounds, and a trial calls a model for
seconds or minutes. So the read is always on, with no config key.

## Consequences

- `not_seen` is not a proof that the skill did nothing. The system prompt
  lists its name and its description.
- `succeeded` says nothing about whether the model followed the skill.
- The name can stand for two texts. In the `without` arm of a revision it
  is the old text.
- Do not compare only the trials that loaded the skill. Whether a model
  loads it depends on the trial, so that comparison shows a selection and
  not an effect.
- A rollback can drop the read and the words on the page, and leave the
  column.
