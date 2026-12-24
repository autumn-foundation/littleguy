# ADR: A metaskill writes the skill

## Status

Proposed, 2026-12-12. Mark's skills littleguy filed it as idea #10, "keep
a metaskill, not a shelf of accepted skills". Mark asked that every claim
be checked first. The check corrected two numbers and one reading of the
method (see Context). It amends ADR 0024 (skills) and ADR
`a-skill-proves-its-gain`. It builds on ADR `a-gate-picks-the-context`.

## Context

`propose_skill` drafts a `SKILL.md`, the eval gate measures it, and the
owner accepts it. The accepted file is then reused as it is, on every
later task of its kind. One controlled study says that this shape keeps
less of its gain than it seems to:

- **Do Self-Evolving Skills Generalize to Held-Out Tasks?** (arXiv
  2609.39148). Six methods (five self-evolving and a one-shot skill), one
  model, one agent, one split, six benchmarks, 36 final skills. The test
  tasks stay locked until each skill is frozen. 21 of the 36 skills beat
  no skill on their training tasks. Of those, 5 keep the whole gain on
  the test tasks, 13 keep part of it and 3 keep none. Two of the three
  are harmful. Retention runs from +3.4 to -15.0 points. 10 of the 36
  test scores fall below no skill.
- The skills that carry over worst turn a fix for one training task into
  a rule for every task: a column name, an output file.
- **GSO**, the authors' method, learns "how to write skills, not the
  skill itself". It keeps a metaskill: a short guide in six parts (read
  the task, choose tools and sources, write the procedure, check the
  result, find what went wrong, repair in one retry). For each task the
  model writes a fresh skill from the metaskill and what the task shows.
  The skill is thrown away after the task. GSO is the best arm on all six
  benchmarks, and the only arm with no test score below no skill. Its
  gains over no skill are +32.5, +17.7, +17.4, +30.0, +12.8 and +11.7
  points.

The check of the idea against the paper corrected three points:

- SkillOpt's -12.5 retention is on SpreadsheetBench. On SWE-bench it is
  -2.5. EvoSkill's -5.0 on SWE-bench holds.
- The metaskill is not frozen. It starts from a human-written guide, and
  it learns: each edit changes one part only, and it is kept only if it
  fixes more than twice as many validation tasks as it breaks. So a
  human-only metaskill is not what the paper tested.
- GSO also gets a retry at test time, and the authors name that as a
  confound. It still loses 5.2 points of retention on HealthBench.

A second study bears on the registry that stays. **Evaluating AGENTS.md**
(arXiv 2602.11988v3): context files that the LLM wrote lower success by
0.5% and 2%, and add 2.45 and 3.92 steps. Files that developers wrote
raise it by 2.4% on average, but that is not significant (p = 0.21).
Their instructions are followed. So a short, human-written file of house
rules is the safe use of a standing file, and a long one is a cost.

littleguy has the pieces already. The eval gate measures a change with
and without it, in fresh read-only trials (ADR
`a-skill-proves-its-gain`). The context gate decides per message what
the turn needs (ADR `a-gate-picks-the-context`). The owner adds skills
and an AGENTS.md (ADR 0067, ADR `the-agents-md-of-the-owner`).

## Decision

**The agent keeps one metaskill.** `<skills dir>/.metaskill/METASKILL.md`
holds six sections with fixed headings: `Read the task`, `Choose tools
and sources`, `Write the procedure`, `Check the result`, `Find what went
wrong` and `Repair once`. lg ships a starting text, written by hand from
the `skill-authoring-and-audit` skill and the paper's guide. The
metaskill never names a file, a column, a path or a person. A check
refuses a text with a path or an absolute file name in it, and a section
over 1,500 characters. The owner edits it on the Skills tab, and a write
of the file reloads it like a skill.

**A task gets a skill written for it.** When a turn starts work that no
kept skill covers, lg writes a task skill:

- With `[gate]` on, the gate already asks which kind of context a
  message needs. A new need kind, `procedure`, asks whether the message
  is a task with steps. A yes with no kept skill routed writes a task
  skill.
- With no gate, the agent calls a new tool, `write_task_skill`
  (`Internal`), with the task in its own words.
- One model call reads the metaskill and the task, and writes the skill.
  It sees the task, the tool catalog and the names of the kept skills. It
  never sees the agent's earlier task skills.
- The skill goes into the turn as a block in the message, under the gate
  line. It is not a file and not in the system prompt, so the prompt
  cache keeps its prefix.
- After the turn, the skill is dropped. lg keeps a row in `task_skills`:
  the task digest, the metaskill version, the text, the outcome of the
  turn and its cost. The row is evidence for the metaskill, never a skill
  that loads again.
- The `Repair once` section allows one retry inside the turn, as GSO
  does. The retry counts in the turn's tool rounds, so `max_steps` still
  bounds it.

**The metaskill learns by small, run-tested edits.** A new tool,
`propose_metaskill_edit` (`Internal`), takes one section heading, the new
text of that section, and a null hypothesis. It never edits two sections.
The eval gate measures the edit:

- The cases are the agent's own, one to five, as for a skill draft, plus
  up to 10 kept cases of `skill_evals`. Kept cases are the held-out set:
  the agent did not write them for this edit.
- The `with` arm writes task skills from the edited metaskill, and the
  `without` arm from the current one. Each trial writes its own task
  skill, so the measurement includes the writing step.
- The verdict follows the paper's rule, as a new kernel
  `littleguy_core::metaskill_gate`. A case is fixed when its `with` mean
  is above its `without` mean by more than `margin_percent`, and broken
  when it is below by more than that. A gain needs more than twice as
  many fixed cases as broken ones, and at least one fixed case. The
  kernel has a Verus proof that a gain implies the ratio, with exact
  integer arithmetic. Fewer than 5 trials per arm is `unmeasured`, as in
  `skill_gate`.
- The owner accepts an edit with a gain. An accept writes a new version
  of the metaskill and keeps the old one in `.metaskill/.retired/`. A
  version number is kept in each `task_skills` row.

**The shelf becomes a registry of house rules.** `propose_skill` stays,
with a new required field, `scope`:

- `invariant`: a rule that holds for every task of this agent, such as
  "never push to main". It goes through the eval gate as today.
- `procedure`: steps for a kind of task. With `[skills] mode =
  "metaskill"`, lg refuses it and names `propose_metaskill_edit`.
  With `mode = "shelf"`, it works as today.

Skills that the owner adds or that zerg pushes are never refused. The
owner decides what is house knowledge.

**`[skills] mode` picks the arm, and lg measures both.** `shelf` is the
behavior of today. `metaskill` turns on task skills and the `scope`
rule. The default is `shelf` until the owner switches. A new owner
request, `compare_skill_modes`, runs the kept eval cases of every skill
in two arms: with the shelf of procedure skills, and with task skills
from the metaskill and no procedure skills. It uses the trial runner of
the eval gate, so it is read-only and charged to the agent. The Skills
tab shows the two means, per case, and a switch. This is the cheap first
experiment: it runs on the agent's own cases, not on a benchmark.

## Consequences

- A task with a written skill costs one more model call. The
  `task_skills` row records that cost, and the Spend answer shows it as
  "(task skills)".
- A detail that fits one task cannot leak into the next one, because the
  skill is dropped. That is the property the paper measured.
- The metaskill is the one learned artifact. Its edits are small, one
  section each, and each is tested by running it. So the pattern that
  over-fits (a fix for one task stated as a rule for all) needs to
  survive a fixed-twice-as-often-as-broken test first.
- The study used one model and one agent harness. The paper does not say
  that GSO wins on a model that lg runs. `compare_skill_modes` measures
  it on this agent before the owner switches. So the default stays
  `shelf` until the owner reads a result.
- Kept procedure skills still work in `metaskill` mode if the owner keeps
  them. A routed kept skill wins over a task skill for that turn.

## Build order

1. The metaskill file, its check, the Skills tab editor, the starting
   text.
2. `write_task_skill`, the `procedure` need kind of the gate, and the
   `task_skills` table.
3. `propose_metaskill_edit` with the `metaskill_gate` kernel and its
   proof.
4. `scope` on `propose_skill`, `[skills] mode` and
   `compare_skill_modes`. zerg renders the switch and the comparison
   (zerg ADR `skills-merge-with-evidence`).

## Build notes

Step 1, the metaskill file (2026-12-14):

- `littleguy_core::metaskill::parse` reads the six sections and names
  every problem of a text: a section missing, moved or added, a section
  that is empty or over 1,500 characters, a line before the first
  section other than a `# ` title, and a line that names a path or a
  file. The path rule finds an absolute, home, drive or relative path, a
  path of folders, and a file name with a known extension. It leaves
  words like "and/or" and "read/write/run" alone, and product names like
  "Node.js" (issue #384). A path of plain words with no common folder
  name in it passes too. A rule cannot find every column or person,
  so those stay with the owner and the eval gate.
- `crates/littleguy/src/metaskill/METASKILL.md` is the starting text,
  written by hand from the fleet's skill authoring guide and the paper's
  six parts. A test checks that it passes its own check.
- `crate::metaskill` reads `<skills dir>/.metaskill/METASKILL.md` at
  each use, so an edit counts at the next use with no reload. With no
  file, the starting text counts. A file that the check refuses is shown
  with its problems, and the starting text counts until it is fixed. A
  write checks the text first, turns Windows line ends into Unix ones,
  drops a byte order mark, and moves the last file into `.metaskill/.retired/`. The digest of the
  text in use names its version, for the `task_skills` rows of step 2.
- The owner requests are `Metaskill` and `SetMetaskill { text }`. The
  skills listing carries the metaskill too. The Skills tab shows it as
  the item "Metaskill" with a form, and a refused save keeps the text
  that the owner sent. `lg skills metaskill` prints it, and
  `lg skills metaskill --write FILE` writes it and prints its new
  version.

Step 2, task skills (2026-12-14):

- `[skills] mode` comes in this step, not in step 4, so task skills are
  off until the owner sets `mode = "metaskill"`. Each task skill is one
  more model call, and the default stays `shelf` as decided above. The
  `scope` rule and `compare_skill_modes` stay in step 4.
- `Kind::Procedure` is a need with no pieces. With `mode = "metaskill"`,
  the gate asks it last: "Is this message a task with several steps, one
  that a written procedure would help the assistant to do well?" Only a
  gate that asks coarse questions asks it. The words gate answers every
  need with a sure yes, so it never asks. A yes, with no kept skill in the
  gate line, writes a task skill before the op.
- `write_task_skill` (`Internal`) is offered when no gate can ask: no
  `[gate]`, the words backend, or a Jev gate with no key. Its answer is the
  skill, inside the turn.
- One call of the model of the assistant writes the skill. It reads the
  metaskill in use, the task, the name and first sentence of each tool of
  the run, and the names of the kept skills. It never reads the
  transcript or an earlier task skill.
- The block goes under the gate line, between `[littleguy task skill]`
  and `[/littleguy task skill]`. `littleguy_core::task_skill` cuts the
  text at 6,000 characters and drops any end line inside it, and
  `clock::unstamped` takes the block off for the pages and the answer
  lookup.
- The engine keeps the block in its history. So a model wrapper,
  `task_skill::wrap`, drops it from each request once its message ends:
  the block at the head of a user message goes, and each result of
  `write_task_skill` becomes a short note. The clock and gate lines stay.
  The message ends at the last answer with no tool call, as for the mask
  of old results, so the requests of one op keep one prefix. The wrapper
  sits outside the lens of the tool catalog, so it reads the real name of
  a call that went through `execute_tool`. The wrapper
  runs in each mode, so a switch back to `shelf` drops what the history
  still holds.
- `task_skills` (schema 27) keeps the key of the call or the op, the
  source (`gate` or `tool`), the task digest, the metaskill digest, the
  text, the model and the usage. A retry with the same key reads the row
  and calls no model. After the op, each row of the op gets its outcome:
  `answered`, `no_answer`, `waiting` or `failed`. A row of the op is its
  gate row, or a call of its run: a call key starts with the run id. The
  op notes the newest row after the ticks that ran first. So a tick before
  or after the op leaves its rows empty.
  The log keeps the newest 1,000 rows.
- The Spend answer shows the calls as "(task skills)". The metaskill item
  of the Skills tab, and `lg skills metaskill`, show the mode and the
  newest 10 task skills with their outcome and version.

Step 3, edits of the metaskill (2026-12-14):

- `littleguy_core::metaskill_gate` marks each case `Fixed`, `Broken` or
  `Held`. A case is fixed when `with_sum * without_n` is above
  `without_sum * with_n + margin * with_n * without_n`, and broken the
  other way round. The counts are `u32` and the sums `u64`, so each
  product fits in `u128`. A gain needs at least one fixed case and
  `fixed > 2 * broken`. `formal/verus/src/metaskill_gate.rs` proves that
  each mark is the plain reading of the means, that no case is both fixed
  and broken, and that a gain means the ratio. Fewer than 5 trials per arm
  is `unmeasured`.
- `propose_metaskill_edit` (`Internal`) is offered in `metaskill` mode.
  It takes `section`, `text`, `null_hypothesis` and 1 to 5 `evals`. The
  section name matches in any case. The edited metaskill must pass the
  check of step 1, and an edit that changes nothing is refused. The kept
  cases are the first case of each kept skill, then the second ones, up
  to 10. A new edit of a section replaces the waiting one.
- `metaskill_edits` (schema 28) keeps the section, the new text, the whole
  edited metaskill and the digest of the metaskill that it edits. Its run
  is a row of `skill_eval_runs` with the subject `metaskill` and the name
  `metaskill:<id>`. A skill name never holds a `:`, and each copy of a run
  keeps its name, so a restart keeps its edit. The runs share the daily
  trial cap and the spend of the skill evals.
- A trial of an edit runs `lg run --trial --task-skill`. The flag turns
  on `metaskill` mode and writes a task skill for each op, with no gate to
  ask. Its rows take the source `trial`. The trial offers neither
  `write_task_skill` nor `propose_metaskill_edit`. The calls that wrote
  its task skills count in its usage, since the cost ledger does not hold
  them. The `with` arm holds the edited metaskill and the `without` arm
  the one in use. The basis of a run counts the metaskill of each arm that
  has a file, so an arm with no file keeps the basis of before.
- An edit whose base is not the metaskill in use goes `stale`: at its run,
  at an owner write of the metaskill, and at an accept. A stale edit never
  runs and never writes.
- The owner request `DecideMetaskillEdit { id, accept, anyway }` accepts
  or declines an edit. An accept needs a `gain`, or `anyway`. It writes the
  edited metaskill through the check, and the last version goes to the
  retired folder. A `no_gain` run marks its edit, and the owner may still
  accept it. The metaskill item of the Skills tab lists the newest 10
  edits with their verdict, the counts of the cases, the means, Accept (or
  Accept anyway) and Decline. `lg skills metaskill` prints them, and
  `--accept EDIT [--anyway]` or `--decline EDIT` decides one.

Left for step 4: `scope` on `propose_skill` and `compare_skill_modes`.

Step 4, scope and the comparison of the modes (2026-12-14):

- `propose_skill` requires `scope`: `invariant` or `procedure`. Any
  other value, or none, is refused with both words explained. In
  `metaskill` mode a `procedure` is refused with a message that names
  `propose_metaskill_edit` and the `invariant` scope. `skill_drafts`
  keeps the scope (schema 29, `''` for an old draft or an owner draft).
  `list_plans` shows it on a draft.
- The scope of a kept skill is the scope of the draft that its file
  holds: an accept clears the scope of the other accepted drafts of the
  name, since the owner may accept an older draft over a newer one. An
  owner add and a retire clear it too. A skill that the owner added, that zerg pushed, or whose draft came
  before this step has no scope, and both arms keep it.
- The owner request `CompareSkillModes` queues one eval run with the
  subject `modes` and the name `modes:compare`. Its cases are the kept
  cases of every skill, the first of each skill first, up to 30. An open
  comparison is not queued twice. It needs the skill evals on and at
  least one kept case. The newest comparison stays past the bound of the
  run log.
- The `with` arm is the skills folder without the procedure skills, and
  each op writes a task skill (`lg run --trial --task-skill`). The
  `without` arm is the folder as it is, in shelf mode (`lg run --trial
  --shelf`), whatever the mode of the agent. The verdict is the
  `metaskill_gate` of step 3: the metaskill wins when it fixes more than
  twice as many cases as it breaks.
- The metaskill item of the Skills tab shows the procedure skills that
  the metaskill arm drops, the newest comparison with its verdict, its
  means and the means of each case, and a button that asks for a new one
  while none runs. lg has no config writer, so the switch is the
  `[skills] mode` key on the Config tab, and zerg renders it.
  `lg skills metaskill --compare` asks from the command line, and
  `lg skills metaskill` prints the result.

Task skills with no `[refine]` section (issue #383, 2026-12-24):

- A task skill goes into the turn, not into the profile overlay. So
  `mode = "metaskill"` writes task skills with no `[refine]` section, and
  the owner surfaces now agree: the metaskill, its edits, a write of it
  and the task skills work there too. The skills listing carries them with
  a line that says that no kept skill loads.
- The writer names no kept skill there, since the run has no `load_skill`.
- The actions on kept skills and drafts, the vet, the consolidation and
  the comparison of the modes still need `[refine]`: they work on kept
  skills, which load only through the overlay. In `shelf` mode with no
  `[refine]`, all of it stays off.

Left for zerg: the mode switch and the comparison on its Skills page.
