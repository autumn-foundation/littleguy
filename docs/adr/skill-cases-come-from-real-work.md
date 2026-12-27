# ADR: Skill cases come from real work

## Status

Accepted, 2026-12-27. Mark asked how much of Microsoft SkillOpt littleguy
has already. Two parts were missing, and he asked for a design of both.
This ADR is the first: test cases from past conversations. ADR
`a-kept-skill-improves` is the second and builds on it. It amends ADR
`a-skill-proves-its-gain`. zerg shows it (zerg ADR
`skills-improve-from-real-work`).

## Context

`propose_skill` takes one to five eval cases, and the agent that wrote the
skill writes them. ADR `a-skill-proves-its-gain` names the gap: "The agent
writes its own cases, so it can write easy ones. [...] A held-out set of
owner cases is a later step." The author picks the task, the checks and
the do-no-harm case. A gain on them says that the skill does what its
author meant. It does not say that the owner needed it.

SkillOpt-Sleep (the nightly mode of github.com/microsoft/skillopt, a
preview) reads past sessions and turns them into tasks. We read its source
at commit `f0f55be`:

- One model call per session writes up to three tasks. The model sees up to
  six prompts of the person and the end of the last answer. It writes a
  rubric, or fixed checks, and says whether the person was satisfied.
- A task with nothing to check is dropped.
- Nothing tests a new task against what happened. A check that the good
  answer fails, or that the bad answer passes, goes into the set.
- Its comments warn that a literal check can be gamed. The optimizer wrote
  the expected string into the skill, "observed twice in practice". So it
  prefers a rubric with a model as judge.

We keep fixed checks and no model judge, as ADR `a-skill-proves-its-gain`
decided: a verdict from code can be proved and repeated. The gaming is real
for us too, and the rules below for the two sides answer it.

littleguy has what a miner needs. The runtime database holds each message
of the owner, each answer and each tool call for `[runs] keep_days`, 30 by
default. `coach_repeats` shows the pattern: a model proposes, and code
checks each quote (ADR `a-correction-given-three-times`).

## Decision

**A session case is a test that littleguy makes from a real message.** It
has the shape of an eval case, with its source beside it. There are two
kinds:

- **`correction`**: the owner answered the reply with a correction. The
  checks hold what the owner asked for.
- **`accepted`**: the owner went on with no correction. The checks hold
  what made the reply right. Such a case guards what works today.

Both kinds matter. A set of corrections alone cannot show what a new skill
breaks.

### Which messages

- Only messages of the owner from the web, the CLI and zerg, the same ones
  that `coach_repeats` reads. A colleague, a chat service, an editor and a
  tick stay out.
- **For a kept skill**: the ops that loaded it. `gate_log` gains the
  message id of the op, since a row has only a time today. A row from
  before has none and gives no case.
- **For a draft, and for a kept skill that did not load**: one model call
  reads the last 150 messages, 400 characters of each, with the `trigger`
  and the `boundary` of the record. It names up to ten that the skill is
  for. The author of the skill does not choose them.
- The op that proposed the draft never gives a case for it.
- An op with a call that does more than read gives no case. A trial is
  read-only, so it could not do that work.

### The draft of a case

One model call per message reads the message, up to five earlier messages of
the same conversation, the reply and the next message of the owner. It
writes a task that stands alone, since a trial has no conversation and no
memory. It writes one to three checks, and a quote of the correction. It
answers `drop` when the task depends on the day, on live data or on
something that the messages do not say.

### Code decides whether the case holds

Each rule runs with no model. A case that fails one is dropped, with the
reason in the log.

1. **The checks agree with what happened.** The recorded reply of a
   `correction` must miss full credit. The recorded reply of an `accepted`
   case must get full credit. This is the test that SkillOpt-Sleep lacks.
   It costs nothing, because the replies are in the database.
2. The quote of a correction is in the next message of the owner, letter
   for letter. A `contains` check of a correction is in the words of the
   owner, so the model cannot invent what the owner wanted.
3. The task has no number, link or name that the message and the earlier
   messages lack. The check of `coach::repeats` does this today. The task
   may not hold the text of a `contains` check either, unless those messages
   hold it. The next message is the answer, so a task that repeats it would
   test nothing.
4. The case passes `skill_gate::refusal`, as each case does.
5. No text of the case holds a secret of the config (`patches::scannable`).
6. No case came from the same message, and the owner did not drop one from
   it.

A case that passes joins by itself. The owner does not have to approve it,
because a queue of cases to read would leave the set empty. The owner sees
each case with its quote and can change or drop it. This differs from the
prompt cases, where the owner saves each draft (ADR
`a-prompt-edit-proves-itself`). There, nothing checks the draft against a
reply that the owner accepted.

### Two sides that never mix

- Each session case is `train` or `held_out`, by the hash of its message
  id, as a prompt case is (`prompt_gate::Side`). It never changes side.
- A new case with a check text that an existing case has takes the side of
  that case. If the matches are on both sides, the case is dropped. So an
  edit that writes the expected string into a skill cannot win on the
  held-out side with that string.
- The assistant never sees a held-out case. `list_plans` and the answer of
  `propose_skill` give the counts and the means only.

### What the gate does with them

A run of a draft adds up to `session_cases` session cases to the cases of
the author, held-out ones first and corrections first among them. A re-run
of a kept skill does the same. A draft that revises a kept skill takes the
cases of that skill too, and a merge takes those of its sources. A run
chooses its cases once, so a run that waits for the daily cap goes on with
the same ones.

A new kernel, `littleguy_core::real_gate`, takes the verdict of
`skill_gate` over every case, and then reads the session cases alone:

| Verdict over every case | Session cases | Result |
|---|---|---|
| not `gain` | any | as it is |
| `gain` | fewer than 3 | `gain`, evidence `author` |
| `gain` | mean with the skill is below the mean without it | `no_gain` |
| `gain` | the mean holds, and no case tells the arms apart | `gain`, evidence `author` |
| `gain` | the mean holds, and a case tells the arms apart | `gain`, evidence `real` |

So easy cases of the author can no longer hide a loss on real work. An
agent with a short history works as today, and the owner sees that only
the author tested the skill. The council decides as today. `formal/verus`
proves that `real` needs three session cases with a mean that holds and a
case that tells, and that the kernel never turns another verdict into a
`gain`.

### When it runs

- **For a draft**: in the eval task, after the vet and before the first
  trial, once per draft. A look that fails is not tried again. A draft that
  waits for the daily cap comes past at each poll, and would ask the model
  each time.
- **For kept skills**: after the nightly reflection, when at least three
  ops loaded the skill since the last look. The Sprite is awake then, so it
  adds no wake.
- It runs beside the loop, under a Sprite task hold (ADR of the background
  work, littleguy#292).

### Where a case lives

A table `session_cases` holds the skill or the draft, the kind, the task,
the checks, the side, the message ids, the quote and the state. A skill
keeps its newest 20. An accept moves the cases of the draft to the skill. A
merge takes the cases of its sources, and a retire deletes them.

`lg skills cases` prints the cases. `--drop` removes one, and `--edit` with
`--file` gives it another task and other checks. An edited case keeps its
side, so an edit cannot use a check text of the other side.

A case is a copy of words of the owner, and it outlives the purge of the
run. It stays in the store of this agent, beside the conversation. A merge
across agents (`propose_merge`) sends no session case.

### Config

| Key | Default | Bound | What |
|---|---|---|---|
| `[skills.evals] session_cases` | `3` | 0 to 10 | The session cases of one run. 0 turns the mining off |

The feature is `session-cases`, on by default. It needs `skills`,
`trajectory`, `history-find` and `sealed-keys`. With no `[refine]` section,
no skill loads, and no past message is read. The model of that section makes
the calls.

## The cost

At the defaults, three session cases add 30 trials to a draft. A draft with
two cases of its own goes from 20 trials to 50. `daily_trials` is 100 by
default, so two such drafts fill a day, and a third waits. The mining costs
one call to pick and up to ten to write, with no trial.

## Consequences

- A skill about work that changes things, such as opening a pull request,
  gets few session cases. A trial cannot do that work.
- "The owner went on" is a weak sign of a good reply. The owner may have
  given up. So an `accepted` case only guards, and rule 1 bounds what it
  can claim.
- Fixed checks see format, missing parts and wrong facts. They do not see
  tone. A correction such as "too harsh" gives no case.
- Mined cases come from messages that the agent may have in its memory. A
  trial has no memory, so the memory cannot answer for the skill.
- The reflection that drafts a skill reads recent work. So a held-out case
  is one that the author did not choose, and not always one that it never
  saw.

## Build order

1. The message id in `gate_log`, the table, the kernel of the case rules
   with its tests, and `real_gate` with its proof.
2. The pick, the draft of a case and the nightly look.
3. The session cases in the runs, the evidence word in the Skills listing
   and `lg skills cases`.
