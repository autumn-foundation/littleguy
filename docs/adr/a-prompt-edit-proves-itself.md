# ADR: A prompt edit proves itself

## Status

Accepted, 2026-12-12, and built. Mark's research littleguy filed item #36,
"Automated prompt optimization reality checks". Mark asked whether it is
a good use of harvest cascades. It amends ADR 0013 (the refine loop). zerg
shows it on a Prompt tab (zerg ADR `the-prompt-tab`).

## Context

`lg refine propose` (ADR 0013) asks the model once for a profile overlay.
It reads the transcript tail. Nothing measures the overlay before the
owner reads it. The owner is the whole selector.

Item #36 sweeps ten papers on automated prompt optimization. Each claim
was checked against the full text (project file
`skills-research/verify-prompt-optimization-36.md`). Four claims were
stretched or blended. These findings hold:

- **An edit from failure traces wins at low cost.** ReAPO (arXiv
  2611.36061) is a plain ReAct loop over per-item scores and traces. It
  matches or beats GEPA at 2.5 to 7.8 times fewer rollouts ($17.4 vs
  $64.5). Without traces it loses up to 35 points on a proprietary task.
  On familiar public tasks, a frontier optimizer loses at most 3.4.
- **Diagnose first, then edit.** From a planted defect, GEPA falls from
  23.81% to 13.50% on GSM8K. It never names the cause. VISTA (arXiv
  2603.18388) writes labelled hypotheses, then one edit per hypothesis.
  It reaches 87.57%.
- **Gains do not always leave the training set.** On KG extraction (arXiv
  2506.19773), in-domain gains of +0.08 to +0.11 F1 fall to -0.04 to +0.02
  on another dataset.
- **Prompts fix rules, not knowledge.** AIR (arXiv 2604.09418): prompt
  optimizers win on a remapped label rule (GEPA 96.88%). On closed-book QA
  a nearest-neighbour lookup wins, 81.7% to 50.8% for GEPA.
- **A prompt can lose its gain on another model.** PromptBridge (arXiv
  2512.01420) finds drops of 10.77 points across families and up to 70%
  relative within one. GEPA and ReAPO find prompts that transfer well. So
  a model change calls for a measurement, not a guess.
- **One agent at a time.** MAS-PromptBench (arXiv 2606.23664): optimizing
  one agent gains +4.2 points on average. Multi-agent setups gain -0.5 to
  +2.3, and -2.1 at ten agents.
- **Shorter is a tie-break, not a weight.** Promptomatix (arXiv
  2507.14241) cuts prompt length 43% at 99.9% of the score. Its lambda
  was fit on prompts of 11 to 29 words, and its penalty is
  exp(-lambda * length). Over a prompt of 2,000 tokens it is near zero.
  So the lambda does not carry.

lg already has most parts. The skill eval gate (ADR
`a-skill-proves-its-gain`) runs fresh read-only trials with `lg run
--trial`, in both arms, at least five times per case. The trajectory
feature writes each trial as ATIF. The metaskill ADR (littleguy#294)
adds an edit rule: a gain needs more than twice as many fixed cases as
broken ones.

### Why not the harvest refine loop or a cascade

Mark asked whether this is a good use of harvest cascades. In part:

- **The cascade strategy is not an optimizer.** `agent_sample` with
  `cascade` runs a cheap model, then a stronger one when a check fails.
  It routes one task across models at run time. It never changes a
  prompt.
- **The refine loop and the dataset sweep fit the idea.** `agent_refine`
  proposes overlays from recorded runs, probes them by replay, and waits
  at an adoption gate. `agent_sweep` scores a strategy over a fixed item
  list. Together they are a GEPA-shaped loop.
- **They cannot measure lg's assistant today.** The assistant is the
  durable agent `assistant/<owner>`. `agent_refine` refuses a durable run
  as `RefineSourceNotReplayable` (harvest #2577 kept the refusal). A sweep
  reads only the active overlay, so it cannot score a candidate. Its draws
  are `agent_loop` runs of the bare kind profile. They lack the memory
  block, the clock, the owner profile, AGENTS.md and the context gate.
  A score there measures another agent.

So lg uses the harvest parts that fit: the overlay store, the activation
log, `ModelProposer` and the ceilings check. The measurement stays on
`lg run --trial`, which runs the real op path. An autumn-harvest issue
asks for a sweep that pins an overlay version and a held-out gate in
`agent_refine`. When both ship, lg can move the loop onto the engine.

## Decision

**The agent keeps prompt cases.** A case has the shape of a skill eval
case: a `task` and one to five `contains` or `absent` checks. A store
table `prompt_cases` keeps them. Cases come from three places:

- The owner writes one on the Prompt tab or with `lg refine case add`.
- The owner marks a reply as wrong. One model call drafts a case from
  that turn: the message as the task, and checks for what went wrong. The
  owner edits and saves it. Nothing joins the set without that save.
- The kept eval cases of accepted skills join as read-only cases.

**Each case has a fixed side.** The side is a hash of the case id: two in
three cases train, one in three are held out. A case never changes side.
The proposer never reads a held-out case, its task or its trials. A run
refuses to start with fewer than three cases on either side, and it
names the count that it needs.

**A run diagnoses, then edits, then measures.** `lg refine optimize`, the
Prompt tab or an owner wake schedule starts a run. A run is a background
job under a Sprite task hold, like the skill evals. A wake sends a `key`.
A retry with the same key gets the first run and starts no new run
(issue #313). When the log prunes a run, it deletes the key of that run.

1. **Base.** Each train case runs `trials` times (5 by default) under
   the active overlay. Each trial writes its trajectory.
2. **Diagnose.** One model call reads the 15 lowest train trials: the
   task, the checks that failed and the trajectory. It writes at most
   five hypotheses. A hypothesis has a label, a cause, the trials that
   show it and a kind: `rule`, `format`, `tool` or `knowledge`.
   A retryable model error leaves the run open for the next pass. A
   permanent refusal, such as a brief longer than the model window, ends
   a prompt or skill run as `unmeasured` with a note. The next run can start.
3. **Route knowledge away.** A `knowledge` hypothesis never becomes a
   prompt edit. The run report lists it with "teach this as a memory
   fact". The prompt is the wrong place for facts.
4. **Edit.** For each of the top `k` other hypotheses (3 by default), one
   `ModelProposer` call writes one overlay. The lg template asks it to
   address that hypothesis only, in the prompt, guardrails or tool
   guidance. The store checks each overlay under the refine ceilings, as
   today.
5. **Screen.** Each candidate runs the train cases `trials` times. A
   candidate goes on when its train mean is above the base. A candidate
   also goes on when its train mean equals the base and its prompt text
   is at most 90% of the base's length. So a trim can reach the `trim`
   verdict. At most two go on, the highest mean first, then the shorter.
6. **Hold out.** The survivors and the base run each held-out case
   `trials` times, with arms in turn. A new kernel decides on the
   held-out scores only.
7. **Report.** The winner is stored as an inactive version by
   `lg-refine`, as today. The report keeps the hypotheses, the dots of
   each arm on both sides, the prompt diff and the spend of the run.

**The verdict is a kernel with a proof.** `littleguy_core::prompt_gate`
decides from the held-out scores alone, with no model:

- `unmeasured` when a held-out case has fewer than `trials` scores in an
  arm, or `trials` is under 5.
- `gain` under the edit rule of the metaskill gate: a case is fixed when
  its candidate mean is above the base mean by more than `margin`, and
  broken when it is below by more than that. A gain needs at least one
  fixed case and more than twice as many fixed as broken.
- `trim` when no case is broken, and the candidate's prompt text is at
  most 90% of the base's length. This is the length rule, as a separate
  verdict rather than a weight.
- `no_gain` otherwise.

Two candidates with `gain` rank by fixed minus broken, then by the
shorter prompt. The arithmetic is exact integers, as in `skill_gate`.
`formal/verus/src/prompt_gate.rs` proves that `gain` implies the ratio,
that `trim` implies no broken case and the length bound, and that
`unmeasured` comes first. If littleguy#294 lands first, `prompt_gate`
calls its `metaskill_gate` rule rather than a copy.

**The owner adopts.** No run activates a version. The owner reads the
report and taps Activate, as with every overlay today (ADR 0013). A
`no_gain` run stores no version, but the report stays in a log with its
hypotheses. The next diagnose call reads a train-only view of the five
newest reports: the hypotheses, the edits and the train scores. It
never reads a held-out score, a verdict or an owner choice. Each of
those comes from the held-out side, so reading them would fit the next
edit to the held-out cases.

**A model change measures the active edit again.** The skill evals queue
re-runs on a model change. The same hook queues a prompt check: the
held-out cases under the active overlay against a control on the new
model. The control is the active overlay with only the prompt,
guardrails and tool guidance reset to the config. Its skills and every
other part stay the same. A `{}` control would also drop the skills
(ADR 0013), so a skill could hide a prompt that no longer helps. When the active overlay no longer has `gain` or `trim`, the Prompt tab
and the inbox say "this prompt edit no longer helps on <model>". They
offer Roll back and Optimize again. lg never rolls back by itself.

**One agent at a time.** A run optimizes the overlay of its own agent
only. zerg's fleet prompt is a start text, never a joint target. A
coordinator and each child run on their own cases.

**What an edit may change.** The prompt, guardrails and tool guidance. A
run never edits skills, which have their own gate. It never edits the
model, the bounds or `read_only`.

**Spend is shown, not capped.** A run makes `trials * |train| * (1 + k)`
train trials, and up to `trials * |held-out| * 3` held-out trials. The
Prompt tab shows the count and the mean cost of a recent trial before a
start. Trials charge the agent as "(prompt evals)". `[refine.optimize]
max_trials` bounds a run when set. It has no default (ADR 0034).

**Config.** `[refine.optimize]` holds `trials` (5), `k` (3),
`margin_percent` (10, as the skill gate), `timeout_secs` (300),
`max_steps` (20), `max_trials` (none) and `on` (true when `[refine]` is
set). The section is new, so zerg regenerates its schema.

### Not adopted

- **A Pareto pool, merges and bandits.** GEPA keeps a Pareto front, and
  arXiv 2605.14553 screens many prompts with pure-exploration bandits. A
  run here has at most three candidates. The screen step is enough until
  `k` grows.
- **A learned prompt bridge.** PromptBridge trains a mapping between
  models. lg measures the active edit on the new model and lets the
  owner run the loop again.
- **Per-query prompt choice.** arXiv 2602.01711 picks a prompt per query.
  The context gate already picks context per message
  (ADR `a-gate-picks-the-context`).

## Consequences

- An overlay from `lg refine optimize` comes with held-out evidence. An
  overlay from `lg refine propose` still comes with none, and the page
  says so.
- The loop needs cases. A new agent has none, so the owner sees an empty
  Prompt tab with "mark a wrong reply to start".
- Contains and absent checks catch rule and format failures well. They
  miss tone and judgement. The held-out side protects only what the
  checks can see.
- Three in each side at five trials is 30 held-out trials per arm pair.
  Small sets still mislead (ReAPO warns of it), so `trials` stays at 5 or
  more and the report shows each dot.
- When the engine gains an overlay pin for sweeps and durable refine
  sources, a later ADR can move this loop onto `agent_refine`. The cases,
  the kernel and the pages stay.
