# ADR: A kept skill improves

## Status

Accepted, 2026-12-27. Mark asked for it with ADR
`skill-cases-come-from-real-work`, which gives it its cases. It takes the
loop of ADR `a-prompt-edit-proves-itself` and points it at a kept skill.
zerg shows it (zerg ADR `skills-improve-from-real-work`).

## Context

A kept skill changes today only when the assistant decides to draft a
revision. Nothing looks for its failures. The prompt optimizer has the
whole loop: base, diagnose, edit, screen, hold out. It says "A run never
edits skills, which have their own gate".

Four sources bear on the design. Each number below was checked against the
paper or the repository.

- **SkillOpt** (arXiv 2605.23904) makes small edits to one skill and keeps
  an edit only when a validation score rises. Its own study shows what the
  check is worth. A weak model with no check fell from 0.554 to 0.026 on
  SearchQA in five nights, and with the check it stayed at 0.570. The study
  has one seed.
- **It helps, and part of the gain does not carry over.** In an
  independent study (arXiv 2609.39148), SkillOpt was the best earlier
  method on two of six benchmarks. On SpreadsheetBench its skill gained 25
  points on the training tasks and 12.5 on the locked test tasks. On RBio
  Omics it ended 13.1 points below no skill. So the verdict must come from
  cases that no step of the loop read.
- **SkillLens** (arXiv 2605.23899) changed the share of successes in what
  the writer of a skill reads. All failures was the worst mix each time.
  The best mix depended on the domain. Our diagnosis reads failures only.
- **EvalOpt** (arXiv 2612.02431) keeps working on one correction after a
  failed edit, and gives the next try what went wrong. It gained 8.0 points
  over its start, against 2.4 for SkillOpt and 2.6 for GEPA at equal
  budgets. On the four domains of its ablation it reached 72.1%, against
  68.2% for a fixed number of tries and 67.4% for free switching. This is
  about evaluators and not about skills, and the authors do not claim a
  cause. Our loop gives each cause one try, so it drops a right cause
  after one bad edit.

## Decision

**`lg skills improve <name>` runs the loop on one kept skill.** The engine
of `prompt_evals` gets a second subject. The pinning, the restart, the
trials and the spend stay shared. The subject gives the text to edit, the
way to build an arm and the way to store a winner.

### The cases

- The train side: the cases that the author of the skill wrote, and the
  `train` session cases.
- The held-out side: the `held_out` session cases, and each do-no-harm
  case.
- Keep every do-no-harm case. Skip an authored train case if it shares
  a check text with one. Then skip session cases that share a check text
  with a remaining authored case on the other side. Use the same text
  comparison as for session cases. This changes no stored side.
- A run needs three session cases on each side. With fewer, it does not
  start, and it says how many are missing. It never falls back to the cases
  of the author, because the loop would then grade itself.

### The run

1. **Base.** Each train case runs `trials` times with the kept text. Each
   trial keeps its trajectory and its load word (`skill_load`).
2. **Diagnose.** One call reads the ten lowest train trials and the five
   highest, so it sees what works beside what fails. It writes at most five
   causes. The kinds are `rule`, `format`, `tool`, `knowledge` and a new
   one, `routing`.
   - `knowledge` goes to the owner as a memory fact, as today.
   - Code sets `routing` for a cause when most of its failed trials have the
     word `not_seen`. The model never asked for the skill, so its description is
     at fault. That edit may change the description only.
3. **Edit one section.** An edit replaces, adds or removes one heading
   section. It never changes the name or a section that littleguy writes
   for a script. The editor reads the cause and what the owner said. It
   never reads the text of the checks, so it cannot copy an expected string
   from them.
4. **Screen, and try the same cause again.** The edit runs on the train
   cases.
   - It passes when its train mean is above the base. It also passes on
     the same mean when its text is at most 90% of the length of the kept
     text, as `prompt_gate::passes_screen` does today. So a shorter text can
     reach the `trim` verdict.
   - It fails otherwise. The next call gets the edit, its trials and one
     question: does the cause still hold? The answer is a new edit for the
     same cause, or `drop` with a reason.
   - A cause ends at a pass, at `drop` or after `tries` edits. Then the
     next cause starts. The run goes on until two edits passed, no cause is
     left or `edits` edits ran.
   - Each edit starts from the kept text, never from a failed edit.
   - An edit stops early when full credit in each trial that is left could
     not make it pass this rule. That is arithmetic, so it changes no
     result.
5. **Hold out.** The two edits that passed and the kept text run each
   held-out case `trials` times, with the arms in turn.
   `prompt_gate::verdict` decides: `gain`, `trim`, `no_gain` or
   `unmeasured`. A `trim` needs at least one successful skill load in a
   held-out answer for the kept text or this edit. Without one, a tie
   tells us nothing about how the skill works when loaded. A description
   can still win a `gain` by itself. A broken do-no-harm case ends as
   `no_gain`, whatever the other cases say.
6. **Draft.** A winner becomes a draft that revises the skill, with the run
   as its evidence. It goes through the vet. It needs no second eval run
   while its text, the skills folder, the config and the model are the ones
   of the run. After a change, the normal evals run. A draft of the skill
   that waits already stops a run at its start, because one name waits once.
   When such a draft comes during the run, the run keeps its winner in its
   report and stores no draft.

**The owner accepts, or the council does, as for each draft.** The loop
never writes a kept skill.

**A run with no gain stays in the log.** The next diagnosis of the same
skill reads the causes, the edits and the train scores of the last five
runs. It never reads a held-out score or a verdict.

The retry of step 4 goes into the shared engine, so a prompt run gets it
too. The numbers of EvalOpt are the reason to try it, and not a proof for
skills. The report keeps the number of tries of each edit. So after some
runs we can see whether a second or third try ever wins.

### Who starts a run

- The owner, with a press on the Skills tab or `lg skills improve`.
- An owner wake schedule of zerg, as for the prompt.
- Never littleguy by itself. A run costs real money. It says when a run is
  worth it: "3 corrections since the last look".

### Skills from elsewhere

A skill that zerg pushed, or that the owner wrote, can improve too. Its
draft says that an accept changes the copy of this agent only. zerg sees an
edited copy, as it does today, and its promote takes the text to the
library.

In `metaskill` mode the loop works on what is kept: the house rules and the
skills of the owner.

### Config

| Key of `[skills.improve]` | Default | Bound | What |
|---|---|---|---|
| `edits` | `4` | 1 to 12 | The edits of one run |
| `tries` | `3` | 1 to 5 | The edits of one cause |
| `max_trials` | none | | The trials of one run, when set |

The trials, the margin and the time limits come from `[skills.evals]`.
`daily_trials` does not count these trials, since the owner started them.
The Spend answer shows them as "(skill improve)". The feature is
`skill-improve`, on by default. It needs `session-cases` and
`prompt-optimizer`.

## The cost

With six train cases, three held-out cases and five trials, a run takes at
most 30 trials for the base, 120 for four edits and 45 for the held-out
side: 195. The early stop lowers that. The page shows the count and the
mean cost of a recent trial before the start.

## Options

- **Adopt SkillOpt.** It is a Python program with its own loop and its own
  runner. It would test a skill with no memory block, no clock and no
  permissions of ours. Its check accepts any rise of the mean, on one
  replay.
- **Let a model judge the edits.** The evidence is split. In SkillLens, a
  judge with no guide was right in 46.4% of pairs. With its guide it
  reached 73.8%, on the same pairs that chose the guide. In arXiv
  2609.39148, a judge with five questions agreed with the tests in 85.7% of
  126 pairs, but in 13 of 21 on SpreadsheetBench. A judge may be good
  enough to rank edits one day. A trial measures the thing itself, on the
  model that uses the skill, so trials decide.
- **Rewrite the whole skill.** A small edit says which change helped, and
  the owner can read it.
- **Edit the last failed text.** EvalOpt does so for a few steps, with
  limits on the loss. It needs a second base in each run. We can add it if
  the log shows that second tries win.

## Consequences

- A skill needs at least six session cases before its first run. For a
  skill used once a week that takes weeks.
- Each run on the same held-out cases wears them out a little, because the
  owner accepts what won there. The report says how many runs have used
  each case. New cases keep coming from the nightly look.
- A failure that fixed checks do not see never becomes a cause.

## Build order

1. The subject of the engine, with the prompt loop unchanged and its tests
   green.
2. The retry of a cause, the successes in the diagnosis and the early stop,
   for both subjects.
3. The skill subject: section edits, `routing`, the do-no-harm rule in
   `prompt_gate` with its proof, and the draft.
4. The owner requests and `lg skills improve`.
