# ADR: A skill names what goes wrong

## Status

Accepted in part, 2026-12-27: `propose_skill` and the editor of the
improvement loop have the text. The starting metaskill keeps its text until
a measured run of both texts, which needs a model key and an agent with kept
cases. Mark sent SkillLens beside the two designs on skills.
It amends the text of `propose_skill` (ADR 0024) and the starting metaskill
(ADR `a-metaskill-writes-the-skill`).

## Context

SkillLens (arXiv 2605.23899) compared pairs of skills whose real gains
differ. Seven traits came out of the texts, and three of them agreed with
the gain most often:

- **It names why the agent fails**, and not only that it fails.
- **It is specific enough to act on**: steps that name the tools and the
  objects.
- **It lists the risky actions to avoid.**

With the three in the prompt of the writer, the skills gained 1.55 points
more on average, and more in each of nine cells. A list of general virtues,
such as clear, complete and concise, lost 0.59 points. The effect is small,
and the three traits come from the same benchmarks that tested them.

What our two texts say today:

| Trait | `propose_skill` | Starting metaskill |
|---|---|---|
| Why the agent fails | No. It asks what the agent did before | No. "Find what went wrong" is about a check that failed in this task |
| Specific steps | In `record`, which the model that loads the skill never reads | In part: small steps, each with its result |
| Risky actions | No. `boundary` says when not to use the skill | In part: "Put the risky step late" |

## Decision

**`propose_skill` gains three sentences**, before the one on the null
hypothesis:

> In the body, name how this work goes wrong and why, with what to do
> instead. Name the exact tools and what they really do, but no value that
> belongs to one task. List the actions that do harm here, and say not to
> take them.

**The starting metaskill gains two sentences** in `Write the procedure`:

> Name the way this kind of task most often goes wrong and why, and put the
> step that prevents it before the step where it happens. List the actions
> that would do harm that you cannot undo, and do not take them.

A metaskill that the owner wrote stays as it is.

**The editor of ADR `a-kept-skill-improves` gets the same three points.**

**No check and no score.** Nothing refuses a skill that lacks a trait. A
rule on the text would reward the words and not the gain. The trials
decide.

## How we know whether it helped

The log of the eval runs has the share of drafts with a `gain`. Compare the
drafts before and after the change. Other things change in that time too,
so this is a hint. The starting metaskill can be measured properly, with a
run of the old and the new text on the kept cases (`metaskill_gate`), and
that run comes before the change ships.

## Consequences

- The description of `propose_skill` grows by about 60 words. It is in
  the prompt cache, so the cost is one miss at the upgrade.
- A skill may get longer. The `trim` verdict of the improvement loop pulls
  the other way.
