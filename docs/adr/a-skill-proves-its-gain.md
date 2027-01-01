# ADR: A skill proves its gain

## Status

Accepted, 2026-12-11. Mark asked for it as idea #8, "propose_skill needs
a null-hypothesis gate", and then asked: "What if on a skill proposal, we
also ran evals on it?" It amends ADR 0024 (skills) and ADR 0057 (the
council). zerg shows it on the Skills tab of an agent and on the Shared
page (zerg ADR `skills-show-their-trials`).

Amended, 2026-12-24 (issue #510): a run whose every case scores the same
in each trial of both arms is `unmeasured`. Before, it tied and read as a
gain.

Amended, 2026-12-24 (Mark asked for it): a skill draft must bring a
do-no-harm case, a gain needs one that could show harm, and the skill list
says that the request wins over a skill.

## Context

littleguy bets that an agent drafts skills and so gets better. Three
measurements say that the naive loop makes the agent worse:

- SkillsBench (arXiv 2602.12670v4): self-written skills score 8 to 12
  points below no skill at all. Curated skills score 18 to 25 points
  above.
- reSolve (arXiv 2608.28638): 23.5% of tasks change their reward across
  trials of the same frozen package. pass@3 beats the mean of 3 by 5 to 15
  points. One trial says little.
- @factory Round 22 (arXiv 2610.11835): agent-written tests stay in the
  tree, but they kill at most 0.4% of 60,780 mutants.

The failure is not bad drafts. It is drafts that nobody replicated. Today
`propose_skill` stores a draft, and the owner or the council accepts it.
Nothing asks whether the agent does better with it than without it.

## Decision

**A draft brings its own evals.** `propose_skill` takes two new required
fields:

- `null_hypothesis`: what the agent did before this skill existed, and
  what concretely changes with it. At most 2,000 characters.
- `evals`: one to five cases. A case is a `task`, which is one message to
  the agent, and one to five `checks` on the answer. A check is
  `{"contains": "..."}` or `{"absent": "..."}`, matched without regard to
  case. No model judges an answer.

A case whose checks can never all pass is refused. That is a `contains`
check whose text holds the text of an `absent` check of the same case,
in any case: `{"contains": "OK"}` with `{"absent": "ok"}` or
`{"absent": "K"}`. No answer earns full credit. With equal texts every
answered trial scores the same, so the case measures nothing. The test lowercases as the scorer does, so it refuses only pairs
that the scorer can never pass. The reason names the checks by number.
The same rule holds for the prompt cases that the owner puts and that a
model drafts. Stored cases are not checked again.

**One case tests that the skill does no harm.** SkillNet (arXiv
2603.04448v3) labelled the tasks where a skill made the result worse. In
about 40% of them, the skill overrode what the task asked for: a wrong
output format, a skipped step, a half-filled template. So at least one
case of a draft is a do-no-harm case. Its `differs` says how the request
differs from what the skill does by default, in at most 500 characters. An
example is the same job with another output format. Its checks hold what the
request asks for. The harness cannot tell whether `differs` is true, so the
Skills tab shows it to the owner. Only `propose_skill` asks for the case.
An edit of the metaskill, a lesson of zerg and a prompt case do not. Stored
drafts and kept skills from before the rule stay as they are. A revision of
one needs the case. A merge whose sources fill its case cap, so
that no do-no-harm case is left, is refused.

A draft without them is refused with the reason. A revision replaces
them, as it replaces the text.

**The harness runs the evals with and without the skill.** A task beside
the daemon loop takes the oldest draft whose evals wait. For each case it
runs `trials` fresh trials with the skill and `trials` without it,
alternating the arms. A trial is a child process, `lg run --trial`:

- It runs on a fresh database in its own temp folder, so it has no
  conversation and no memory of the agent. The sealed house keys are
  copied beside it, so it reaches the same model.
- Its workspace is empty too, and it has no project tools. The `evals`
  field of each tool that takes cases says so, because a case that names a
  file of the agent fails in both arms and measures nothing.
- Its telemetry carries the resource attribute `lg.trial` = `true` (ADR
  `opentelemetry`). It runs under the name of its agent, so without the
  mark its lines read as faults of the daemon.
- It reads a copy of the config that the daemon runs, with the same
  model flags. A reload writes the copy again: the reloaded file, with
  each section that waits for a restart (`[model]` among them) kept as
  the daemon started it. So a trial never runs on a model that the
  daemon does not run yet. Each trial reads a private copy of that
  file, and starts only when its digest is the config of its run.
  `--trial` drops the sections that `lg run`
  does not start, rather than refusing them.
- `--skills-dir` names its skills folder: a copy of the folder of the
  agent, with the draft for the `with` arm and without it for the
  `without` arm. A draft that revises a skill replaces that skill in the
  `with` arm and keeps the old one in the `without` arm. So the trial
  asks the right question: is the new text better than what runs now?
- **Every run of a trial is read-only.** A call that does more than read
  is denied, and the model reads the denial. So a trial sends no mail,
  writes no file outside its temp folder and opens no pull request.
- `[skills.evals] timeout_secs` and `max_steps` bound each trial.

**A run measures one basis from its first trial to its last** (issue
#283). The basis is a digest of the config copy and of every skill in
the folder: name, description and body. The run pins it before its
first trial. A run that resumes after a restart or a pause checks it
again. When the skills or the config changed and the run has trials,
the run is superseded and a fresh run queues with the reason "skills or
config changed". A reload between two trials pauses the run in the same
way. So the two arms of one run never mix two folders or two configs.

A trial scores the share of its checks that pass, from 0 to 1000. A trial
that fails, stops early or times out scores 0. Each trial keeps its
score, its exit status, its tool rounds, its tokens, its cost and its
time.

**The verdict is a kernel with a proof.** `littleguy_core::skill_gate`
decides from the scores alone, with no model:

- `unmeasured` when a case has fewer than `trials` scores in an arm, or
  `trials` is under 5. A crash of the harness never reads as a gain.
- `unmeasured` also when no case tells the arms apart. A case tells
  nothing when every trial of both arms has the same score, such as a
  check that any answer passes. It adds the same to both means, so it
  never moves the verdict. The run keeps its means, and its note says
  why.
- `unmeasured` also when the two rules of a gain hold, but no do-no-harm
  case could show harm. A case can show harm only when the mean of an arm
  is above `margin`. At or under it, no trial can fall more than the margin,
  so the case holds whatever the skill does. The `with` arm counts too,
  since a revision may be the first text that obeys the request. At a
  margin of 100% the owner sets no floor, so this rule is off too. A run
  with no do-no-harm case, such as a re-run of an older skill, skips it.
- `gain` when the mean of every `with` trial is at least the mean of
  every `without` trial, and in each case no `with` trial falls more than
  `margin` below the mean of the `without` trials of that case. A tie
  counts as a gain when a case tells the arms apart: the skill costs room
  but does no harm where harm could show, and the owner still decides.
- `no_gain` otherwise.

A merge (ADR `skills-consolidate-before-accept`) asks another question:
whether the merged skill holds what its sources hold. Its `without` arm
has the sources, so a good merge ties at full credit. A case with the
kept mean of its source as a floor can fail, so it counts as a case that
tells, also when every trial scores the same.

Before the kernel, the runner ends a run `unmeasured` when no trial of
one side ended with an answer (exit status 0). Such trials could not
start, sign in or finish, so their zeros are no measurement, and a tie
of zeros never passes as a gain.

The comparison is exact integer arithmetic: `a/n >= b/m` is
`a*m >= b*n`. `formal/verus/src/skill_gate.rs` proves that a `gain`
always means a case tells, harm could show and both rules hold, that a
case can break its floor exactly when its mean is above the margin, that `unmeasured` comes
first, that a constant case adds the same to both arms, and that the sums
never overflow at the bounds of the config.

**The request wins over a skill.** The skill list in the system prompt says
so after its first sentence: "A skill says how you do a task by default.
The request wins over it: when the person asks for another format, step or
result, do what they ask." The skill lens writes it (ADR
`skills-behind-a-catalog`), with the skill catalog on or off. The text is
fixed, so it costs the prompt cache one miss, at the upgrade. It is not in
the `system` text, because an owner may replace that. A build without the
`skill-catalog` feature has no lens and no such sentence. The trials run
with the same sentence.

**A draft is surfaced only with its verdict.** The Skills tab shows the
null hypothesis, each case, each trial of each arm as a dot, the mean,
the lowest and highest trial, and the verdict. The owner sees two modes
before an accept.

- While the evals wait or run, the draft shows "measuring", with no
  Accept button.
- `gain`: Accept and Decline, as before.
- `unmeasured`: the owner may accept it anyway, or run the evals again.
- `no_gain`: the draft closes as `no_gain`. It leaves the waiting list,
  so it frees a slot of the 20, and it goes to the no-gain log.

**The council waits for a gain.** It decides a skill draft only once its
verdict is `gain`. The owner keeps the override; the council does not.

**A rejected-no-gain log.** Each finished eval run stays in the store
with its subject, its reason, its verdict and its means. The Skills tab
lists the no-gain runs, newest first, with a count of how often the gate
fired. The owner may accept a no-gain draft from there with "Accept
anyway". So the log measures whether the fleet keeps anti-skills, and no
decision of the gate is final. The store keeps the newest 500 finished
runs. It never drops a verdict that still stands: the newest run of a
draft that waits, and the newest run of a kept skill. The listing adds
each kept skill's newest run to the bounded log, so newer runs of other
skills never hide a "no longer gains".

**An accepted skill keeps its evals.** An accept copies the cases to
`skill_evals`, by skill name. A new owner request
`rerun_skill_evals { skill, reason }` runs them again: one skill, or every
skill that has evals when `skill` is empty. For an accepted skill the
`with` arm is the folder as it is, and the `without` arm is the folder
without that skill. A `no_gain` here never retires the skill: it is the
owner's skill now. The tab marks it "no longer gains", with the reason,
such as "model changed" or "routing changed". A change of the model in
the config queues a re-run of every skill by itself. The context gate of
littleguy (ADR `a-gate-picks-the-context`) queues one when its routing
fingerprint changes. The store keeps the last fingerprint, so a restart
queues nothing, and a gate turned on or off queues nothing. A retired skill forgets its evals and ends its open
runs, so it is never measured again. A run of a skill that is gone ends
`unmeasured`. A second request `rerun_draft_evals { draft, reason }` runs
the evals of a waiting draft again, such as one that ended `unmeasured`.

**The owner sets the gate in `[skills.evals]`:**

| Key | Default | Bound | What |
|---|---|---|---|
| `on` | `true` | | Off: a draft waits as before, with no evals run, and shows "not measured" |
| `trials` | `5` | 5 to 20 | Trials per arm per case |
| `margin_percent` | `20` | 0 to 100 | How far one `with` trial may fall below the `without` mean of its case |
| `timeout_secs` | `300` | 10 to 3,600 | The cap of one trial |
| `max_steps` | `20` | 1 to 200 | The tool rounds of one trial |
| `daily_trials` | `100` | 10 to 2,000 | The trials that may start in one day |

## The open questions

**Are the trials charged to the proposing agent?** Yes. A trial runs on
the agent's own model and keys, and the cost lands on that agent: the
`spend` answer adds the trials, one row per model with ` (skill evals)`
after its name. So the Spend page of zerg shows what the gate costs, and
an agent that drafts many skills pays for them. `daily_trials` caps it.
A trial that ends after a revision superseded its run still counts for
the cap and the spend, since its calls were paid. It never counts for a
verdict.
At the cap the evals wait for the next day and the tab says so. The
alternative, a fleet pool, hides the cost of a busy drafter, and a
littleguy is one agent per owner.

**Are no-gain skills rejected or surfaced?** Rejected, but never hidden.
The evidence says a self-written skill is more likely to hurt than help,
so a no-gain draft should not take the owner's attention or the
council's vote. It closes on its own and stays in the log with its
trials, where the owner may still accept it. An `unmeasured` draft is
the other way round: the gate knows nothing, so the draft stays and asks.

## Consequences

- A draft costs `2 * trials * cases` trials: 10 to 50 at the defaults.
  The do-no-harm case is most often a second case, so a draft takes 20
  trials or more. On a Claude model a trial of a short task costs a few cents.
- The checks are text checks of the answer. A skill whose gain is in a
  side effect, such as a file that it writes, cannot show it, because a
  trial is read-only. The case must ask for an answer that shows it. This
  is the honest limit of a first version.
- The agent writes its own cases, so it can write easy ones. Both arms run
  the same cases, so a case that every trial passes tells nothing, and a
  run of such cases is `unmeasured`: the council never accepts it. An
  easy case that some trials fail can still tie, and that tie is a gain.
  The owner reads the cases on the tab. A held-out set of
  owner cases is a later step.
- A trial is a process with a fresh database, so it never meets the lock
  of the daemon (`<db>.lock`) and never writes its conversation.
- The gate for agent-written tests (a mutant-kill gate, as in @factory)
  is the same idea on another artifact. It needs a mutation tool in the
  sandbox, so it has its own ADR:
  [a test proves its kills](a-test-proves-its-kills.md).
