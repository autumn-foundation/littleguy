# ADR: Skills consolidate before accept

## Status

Proposed, 2026-12-12. Mark's skills littleguy filed it as idea #11, with
two research notes (R66 and R62). Mark asked that every claim be checked
first. The check found the numbers right, one source misattributed and
one quote that is a paraphrase (see Context). It amends ADR 0024 (skills),
ADR 0046 (saved scripts) and ADR `a-skill-proves-its-gain`. zerg shows it
(zerg ADR `skills-merge-with-evidence`).

## Context

Each skill draft is judged alone. The eval gate asks whether one draft
helps. Nothing asks whether the library still works with it in. Four
results say that the library is where it breaks:

- **SKILL-DISCO** (arXiv 2606.26669, ALFWorld, CodeAct with GPT-4o, 134
  held-out tasks). Inducing a skill per successful trace built 43 skills
  and took success from 96.27% with no skill to 52.99%. Turns went from
  3.63 to 11.51, and cost from $0.0109 to $0.0585 per task. The
  consolidated arm had 5 skills: 99.25%, 3.22 turns, $0.0107. The
  authors: "Without cross-trace consolidation the library is dominated by
  overlapping, trace-specific variants, making skill selection harder."
- **Skill selection has a phase transition** (arXiv 2601.04748):
  accuracy holds to a library size, then drops sharply, and semantic
  confusability between skills drives it more than size alone.
- **A skill does not carry across models.** In EvoSkill (arXiv
  2603.02766, Table 1; the idea cited EvoSkill v2, which has no such
  table), skills evolved with Kimi K2.5 take a Sonnet 4.5 executor from
  24.1% to 8.4%. In the 3 by 3 block of Sonnet, Kimi and gpt-oss-120b, 3
  of 9 cells fall below no skill.
- **Docs rot worst.** SkillScriptBench v2 (arXiv 2610.04008, controlled
  repair, GPT-5.6-Sol with AST guidance) repairs a fault in a script on
  83.3% of runs and 72.0% of tasks in all three runs, but a fault in the
  docs on 75.3% and 52.0%. Without AST guidance, docs repair falls to
  38.7%. A prose-only reviser cannot repair a script at all (0.0).
  AST-guided revision, which names where the defect is and what must not
  change, gains 16.7 points over a raw reviser (GPT-5.5, 53.1 to 69.8). The
  idea quoted the paper as saying a raw agent "repairs scripts while
  breaking documentation". That sentence is not in v1 or v2. The data
  supports it.
- **Review that reads text is nearly worthless; review that reads
  evidence is not.** SkillContour (arXiv 2612.10097, N = 14, 45 held-out
  tasks, one executor): automatic consolidation 44.44%, text review
  49.21% (+4.76), evidence-grounded review 72.70% (+28.25). Evidence is a
  matrix of source patches, the merged skill and replay behavior across
  applicability, procedure, expected effect and boundary. But: "The
  accuracy gains reflected more corrected failures, without evidence of
  improved regression control." Review does not stop regressions.

The caveats are real. SKILL-DISCO's winning skills are compiled
control-flow graphs in a finite-state world, and its no-skill baseline
is already 96%. SkillContour is one domain, one executor, one run per
library. The idea does not need them to transfer exactly. It needs one
property: many individually fine skills hurt, and per-draft review
cannot see it.

## Decision

**A draft carries a structured record.** `propose_skill` takes a new
required `record` beside the text:

- `trigger`: when the skill applies, one sentence.
- `steps`: 1 to 20 steps. Each names a verb and the tools it calls, from
  the catalog.
- `check`: how the agent knows that it worked.
- `boundary`: when not to use it.

lg also keeps the tool calls of the turn that proposed the draft, by
name and order, as `trace`. A skill without a record (the owner's, a
shared one, one from before this ADR) gets one from a single model call
when the consolidation first reads it. The owner can edit any record on
the Skills tab.

**The overlap is computed, not judged.** `littleguy_core::skill_overlap`
compares two records. Its score from 0 to 1000 is the mean of:

- the longest common subsequence of the `steps` tool lists, over the
  longer list;
- the Jaccard index of the tools named in the steps;
- the Jaccard index of the tools in the two `trace`s, when both exist.

Titles and descriptions do not count. Embedding cosine does not count
either: confusability is shared behavior, not shared words. The function
is pure and deterministic, and a property test checks that it is
symmetric and that a record scores 1000 against itself.

**The distinctness gate.** Before its evals run, a draft is compared
with every kept skill and every waiting draft. Above
`[skills.consolidate] distinct_below` (default 600), it is not a new
skill. lg marks it `variant_of` the nearest one and turns it into a
revision of that skill: the draft shows a diff against it, section by
section. The agent's tool answer names the skill and asks for a
revision. The owner can still split it with "Keep as a new skill",
which records the choice.

**The cluster gate.** lg groups the kept skills and waiting drafts by
overlap, with complete-link clustering at `cluster_at` (default 550):
every two members of a cluster overlap at or above the line. A
cluster of three or more queues a merge proposal on its own:

1. One model call writes the merged skill and its record. The prompt
   names each source and tells the model to keep each source's
   `boundary`. The answer must list, per section of the merged text, the
   source sections that it replaces.
2. **Scripts are not merged by prose.** When a source names an accepted
   script, the merge keeps the script by name and digest and changes no
   code. A merge that needs a code change becomes a `propose_script`
   revision of its own.
3. The merged draft goes through the eval gate. Its cases are the union
   of the kept cases of every source, up to 15. The regression rule is
   mechanical: on every source case, no `with` trial may fall more than
   the margin below that source's own kept mean. This is the existing
   `skill_gate` margin rule, run per source. A human review does not
   replace it.
4. An accept writes the merged skill and retires every absorbed source
   into `.retired/`, with a line naming the merge. A decline keeps the
   sources and records the cluster so that it is not proposed again
   until it changes.

A new owner request, `propose_merge`, takes source texts, records and
kept cases from outside the agent, and runs the same steps 1 to 3. zerg
sends it for a cluster across the owner's agents (zerg ADR
`skills-merge-with-evidence`). `tests/fixtures/skill_overlap.json` holds
record pairs and their scores, and a test asserts them. zerg copies the
file, so its copy of the score cannot drift.

`[skills.consolidate] per_category` (default 5) caps the kept skills of
one `category:`. Over the cap, the tab says so, and the next merge
proposal of that category is queued first.

**Docs of a script are generated, not written.** A script draft takes a
new `usage` field: each argument with a name, a pattern and whether it
is required, and each exit code with its meaning. `run_script` checks
the `args` of each call against `usage` and refuses a call that does not
match. lg records each exit code that a run returns. Then lg writes the
section `## Script <name>` of every skill that names the script, between
`<!-- lg:script -->` markers: runtime, digest, the argument table, the
exit codes, and a warning line for an exit code that runs returned but
`usage` does not name. A hand edit inside the markers is refused on
accept. So a doc cannot drift from the interface that `run_script`
enforces. Each accept of a script revision writes the sections again.

**Every kept skill names its model.** An accept stores `validated_on`:
the model of the trials and the digests of the cases. The catalog shows
it to the owner, not to the model. A change of model already re-runs
the evals (ADR `a-skill-proves-its-gain`). A skill whose model differs
from `validated_on` shows "not validated on <model>" until the re-run
ends.

**The review shows evidence, not text.** A merge proposal is shown as a
matrix. Each row is a source. The columns are the four fields of the
record, side by side with the merged record, and the replay results of
the source's cases with the source and with the merged skill. A row
whose merged score falls below its source shows red. The merged text is
one tab away, not the main view. A new owner request,
`skill_consolidation`, returns the clusters, the pending merges and
their matrices. zerg renders it (zerg ADR `skills-merge-with-evidence`).

**`[skills.consolidate]`:**

| Key | Default | Bound | What |
|---|---|---|---|
| `on` | `true` | | Off: no gates, no merges, drafts as today |
| `distinct_below` | `600` | 0 to 1000 | Above this, a draft is a variant |
| `cluster_at` | `550` | 0 to 1000 | The least overlap of each two members of a cluster |
| `cluster_min` | `3` | 2 to 10 | A merge needs this many members |
| `per_category` | `5` | 1 to 32 | Kept skills per category |

## Consequences

- An agent that drafts the same procedure five times gets one skill and
  four revisions, not five siblings. That is the 43-skill arm closed by
  construction.
- A merge costs one model call and the eval trials of up to 15 cases.
  The trials are charged to the agent, as all eval trials are.
- `distinct_below` is a guess, and `cluster_at` is checked on synthetic
  skills only (see the build notes). The cheap first experiment is to take an
  agent's accepted skills, cluster them, and run the route evals of the
  context gate (`gate_log`) before and after the merge. That is about 20
  queries, not a power study. lg exposes it as `lg skills cluster
  --dry-run`, which prints the clusters and the scores and writes
  nothing.
- Review does not stop regressions, so the regression rule and the
  distinctness gate stay mechanical. A human tap on a merge is an
  accept, not a proof.
- A script interface is now declared. An accepted script from before
  this ADR has no `usage`. It runs as today, and its section says "no
  declared usage" until a revision adds one.

## Build order

1. `record` and `trace` on drafts, `skill_overlap` with its property
   tests, the distinctness gate.
2. Clusters, merge proposals with the per-source regression rule,
   retire on accept, `per_category`, `skill_consolidation`.
3. `usage` on scripts, the check in `run_script`, the generated
   sections.
4. `validated_on`.

## Build notes

Step 2 shipped in two parts. Part 2a added the clusters, the category cap,
the `skill_consolidation` request and `lg skills cluster`. Part 2b adds
the merges:

- **The model call of a merge is the assistant's own turn.** lg has no
  one-shot model call outside an op, so a due merge is queued as work for
  the assistant: `list_plans` lists it under `merges_due`. The assistant
  writes the merged skill with `propose_skill` and its `merge`: every kept
  skill of the cluster as `sources`, and for each heading path of the
  body, the sources whose sections it replaces. A section that names no
  source, a heading with no section, and a source that no section names
  are refused.
- **Only kept skills merge.** A waiting draft is revised, not merged. A
  cluster is due when it holds `cluster_min` kept skills. A merge must
  name exactly the kept skills of one cluster, so the cluster is gone
  after the accept.
- The merge draft skips the distinctness gate, since it does what its
  sources do. Its name may be a source's name or a new one, never the name
  of a kept skill that it does not absorb.
- The `with` arm of its eval run is the folder without the sources and
  with the merged skill. The `without` arm is the folder as it is.
- A case with the kept mean of its source counts for the verdict also
  when every trial of both arms scores the same. A good merge ties with
  its sources, and the floor is what it could have failed.
- A `gain` that breaks the per-source rule ends as `no_gain`, with a note
  that names the source. The owner may still accept it anyway.
- An accept retires each source into `.retired/` with a `MERGED_INTO`
  line, and forgets its evals and its record. A decline, of the merge
  draft or of the due cluster with Keep apart (`decline_skill_merge`),
  records the digest of the cluster: each kept name and its record. A
  changed record makes a new digest, and the merge is due again.
- The council accepts and declines a merge draft the same way.
- `propose_merge`, the owner request for a cluster across agents, ships
  in its own PR, before the zerg side. Its build notes follow step 4.

The cluster rule changed after the build (issue #560). It was a single
link at 450. On synthetic libraries of 39 skills over lg's own tools, one
chance link joined two procedures in 50 of 50 libraries, and each such
cluster queued a merge:

- **Each two members must overlap at the line.** One skill between two
  procedures no longer joins them. The nearest clusters join first.
- **The kept skills cluster first, and the waiting drafts then join.** So
  a draft never splits a cluster of kept skills. A merge draft is near all
  of its sources, and it must not take one from the others.
- **The line is 550.** At 450 the new rule still mixed 7 of 50 libraries
  of a second corpus, over the limit of 5. The line of 550 was then fixed
  before the first score on a third corpus. It mixed 4 of 50 with traces
  and 5 of 50 without. The test `skill_clusters` holds all three.
- The mixes that stay are skills with the same tools, such as a news
  digest and a fact check that lost its last step. The score reads tools
  only, so it cannot tell them apart. The eval gate and the owner still
  check each merge.
- The cost is a merge that comes later: about one procedure in four keeps
  its three variants in two clusters. The old rule split or mixed more.
- `distinct_below` stays at 600. The assay left it undetermined, with a
  recall of 0.76 and almost no false variant.

Step 3 ships in two parts. Part 3a adds `usage` to scripts:

- `propose_script` requires a `usage`: positional `args`, each with a
  `name`, a `pattern` and `required`, and the `exits` with a meaning for
  each code. Required arguments come first. A pattern must match the
  whole argument. `littleguy_core::script_usage` checks the declaration
  and each call.
- A new draft names each argument with no `<`, `>`, `[`, `]`, line break
  or hidden character, so the usage line shows one argument for each name.
  A script accepted before this rule still runs (issue 344).
- The digest of a draft covers its usage, so an accept reads what the
  owner saw. Accept copies the usage to the script.
- `run_script` checks the arguments before the sandbox starts. A call
  that does not fit is logged as `refused:` with the reason and the usage
  line, and the code never runs. A script that an owner added, or one
  accepted before schema 23, has no usage and runs unchecked. Its listing
  says so.
- The run log keeps each exit code. The listing, `lg scripts` and the
  Scripts tab name each code since the accept that the usage does not
  declare. The run log keeps its newest 500 rows only, so a small table,
  `script_exits`, keeps each code of a script with its newest run (issue
  341). A retire of the script drops its codes.

Part 3b writes the generated script sections into skills:

- **A skill marks a script with a line**, `<!-- lg:script <name> -->`.
  A frontmatter key would not survive `skills::write`, which keeps only
  the name, the description and the author. The line lives in the body.
- littleguy writes the section after the marker, up to
  `<!-- /lg:script <name> -->`: `## Script <name>`, the runtime, the
  first 12 characters of the digest, the usage line, the argument table,
  the exit code table and a warning for each undeclared code. A section of
  a script that does not exist says that `run_script` refuses it.
- `propose_skill` refuses a draft whose section differs from what
  littleguy writes now, and stores the body with its sections filled. So
  the trials measure the skill with its sections.
- An accept of a skill draft fills the sections again, since a script may
  have changed in between. So the refusal of a hand edit runs at the
  proposal, not at the accept, and a stale section is never refused.
- An accept, an owner add and a retire of a script rewrite the sections
  of each kept skill that marks it, and so does a run that returns a code
  that the usage does not name. A file whose text would not change is not
  written. The rewrite keeps the rest of the file, frontmatter included.
- `add_skill` of the owner keeps the body as sent. zerg tracks the digest
  of the copies that it pushes, and a filled body would read as an edit.
  A pushed skill that marks a script gets its section at the next script
  accept, and zerg then sees it as edited. That is the honest state.

Step 4 stores `validated_on` on the kept evals:

- A run that ends with a verdict records the model of its trials. A run
  restarts on a model change, so one run has one model.
- An accept copies the model and the cases of the newest `gain` of the
  draft to the kept skill. A draft accepted without a gain, `no_gain`
  accepted anyway included, keeps no validation. So a revision drops the
  validation of the text that it replaces.
- A re-run of a kept skill that ends `gain` validates it on its model. One
  that ends otherwise keeps the old validation, so the skill reads as not
  validated on the new model.
- The kept evals hold the model and the cases themselves, not a run id:
  the run log prunes old runs.
- The owner reads it on the Skills tab and in `lg skills`: "validated on
  <model>", "not validated on <model>: last validated on <other>", or
  "before its cases changed" when the kept cases differ from the validated
  ones. The model never sees it.

`propose_merge` ships the owner request for a merge across agents:

- The Skills listing gives each kept skill its record, its kept cases and
  its kept mean. zerg scores the overlap across agents and builds an ask
  from them, with no new request.
- `propose_merge {key, sources}` takes 2 to 8 sources. Each has its agent,
  name, description, body, record, kept mean and kept cases, and `here`
  when it is a kept skill of this agent. A source is named `agent/name`,
  since two agents may keep skills of one name. Each source passes the
  checks of a skill here: the engine check, the record check and the
  case check. An ask of only this agent's skills is refused, since its own
  consolidation merges those. An ask needs the consolidation on.
- lg keeps the ask in `outside_merges` (schema 35). A retry with the same
  key, or an open ask of the same digest, keeps one ask. Closed asks keep
  the newest 20.
- An accepted ask stands for a later ask of its key or digest while its
  merge is in place, since no draft could answer a second ask. The merge
  is in place while the merged skill is kept. It is undone once the owner
  retires that skill, or writes back the source text that had its name.
  A declined or undone ask frees its key, so the owner may ask again.
- `skill_consolidation` lists each open ask in `asks`, with its number,
  digest, sources and draft, also while the consolidation is off. The
  Skills tab shows Keep apart on an ask that no draft answers (issue 545).
- `list_plans` lists each open ask that no draft answers in
  `merges_due`, the oldest 5 at once, with the text of each source, since
  `load_skill` reads only this agent's folder. The assistant answers with
  `propose_skill` and a `merge` whose `outside` is the number of the ask.
- The merge is measured like a merge here. Its cases are the kept cases
  of the ask, one of each source first. Each case of a source keeps the
  floor of that source's kept mean, from the agent that keeps it. The
  trials run on this agent's model.
- The review shows each source with its agent, trigger and boundary.
  An accept retires only the sources of this agent and closes the ask as
  accepted. zerg retires the others on the owner's tap. A decline of the
  draft closes the ask, and so does `decline_skill_merge` with the digest
  of an ask that no draft answers yet. A merge draft that ends `no_gain`
  holds its ask: the owner decides on that draft, and no new draft is
  asked for.
- A source may carry up to 15 kept cases, since a source that is itself
  a merge keeps a merge's cases. Each case takes the case check.
- At the accept, lg checks that each source of this agent is still kept
  with the text that the ask carried, so a revision after the ask stops
  the merge. The others live on other agents: zerg shows them, and offers to
  retire each one after the accept.

The Skills listing names the sources of a kept merge:

- A kept skill gives `merged_from`, each source that its accepted merge
  absorbed, by its name on its agent, with the agent for a merge across
  agents. zerg reads it when the owner promotes the merge to the shared
  library, and offers to demote the shared copies of its sources (zerg
  ADR `skills-merge-with-evidence`).
- It reads the newest accepted draft of the name whose text is the kept
  text, with each script section written the same way. The owner may
  accept an older draft over a newer one, so the id alone does not say
  which draft wrote the file. A skill of another author is an add over
  the merge, so it names no sources. Neither does text that no accepted
  draft wrote.

The record of a kept skill with none is derived:

- lg has no model call outside an op, so the derivation is the
  assistant's turn, as a merge is. `list_plans` lists up to 5 kept skills
  with no record that reads in `records_due`, while the consolidation is
  on. An owner add, a skill that zerg pushed and a skill from before
  records have none.
- Each due skill comes with the digest of its text. The assistant reads
  each with `load_skill` and answers with `record_skill {name, text,
  record}`. A text that changed since the listing, such as an owner add
  over the skill, is refused, so a record never describes another text.
  The refusal gives the new digest, since `records_due` lists a few skills
  at a time and may leave this one out. A skill that has a record says so.
  The record passes the record check of a draft. It has no trace, since
  the turn that derives it did not use the skill.
- `record_skill` and `propose_skill` refuse a step that names a tool that
  the assistant does not have, and list the tools with a close name. The
  overlap compares tool names, so a mistyped name hides a duplicate. The
  tools of the engine count, such as `load_skill` and `memory`. A merge
  across agents may also name the tools of its sources.
- Each record keeps the text that it describes: the text of its accepted
  draft, or the text that `record_skill` read. An owner can also edit the
  file in the skills folder (ADR 0024). A record whose text the skill no
  longer has counts as no record: the listing, the clusters and the
  distinctness gate leave it out, and the skill is due again (issue 566).
  littleguy writes the script sections by itself, so a new section is no
  edit. A derived record from before the text was kept is due once more.
- A kept record of the current text stays: only an accepted draft replaces
  it, and an owner add forgets it, so the skill is due again. The same
  record of the same text again
  answers as the first call did, since a restart may run the call again.
