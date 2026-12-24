# ADR: No change is a pass

## Status

Accepted, 2026-12-19, and built. Mark asked for it after the
`@factory` research digest, Round 62 (Pillar 64). It amends ADR
`coding-in-a-project` and ADR `an-agent-files-issues`. zerg needs no
change to allow the tool (see "The tick rule").

Each research claim below was checked against the full text of its paper
on 2026-12-19: arXiv 2605.07769 v1 and arXiv 2608.29460 v3. The digest
had two errors, and this ADR follows the papers:

- The digest put the 93.6% over-abstention on the prompt "reproduce the
  issue before patching". In the paper it comes from the prompt "Abstain
  or Fix", which offers an explicit way out in prose. Reproduce alone did
  not help: 65.0% to 65.5% for Sonnet-4.6, and 60.5% to 47.5% for
  GPT-5.4 mini.
- The digest read "0.6% false escalation" from 2608.29460. The paper
  reports that 153 of 154 escalations named the real defect. It gives no
  false-escalation rate, and that study is about defective tests, not
  about work that needs no change.

The digest also presented the two papers as two arms of one experiment.
They are two studies of different tasks. No paper tests a callable tool
on work that needs no change.

## Context

A coding agent in a project reads an issue, a CI wake, a board post or
an idea, and acts on it. Each of its tools that ends the work makes a
change: `project_edit`, `propose_branch`, `open_pr`, `issues`. No tool
ends the work with "nothing here needs a change". A run that finds
nothing to fix can only answer in prose, and the tick log then reads
`ran; called project_read, read_issues; answered: …`, the same as a run
that gave up.

The checked findings:

- **Agents change code that needs no change.** Gloaguen, Mündler,
  Müller, Raychev and Vechev, "Coding Agents Don't Know When to Act"
  (arXiv 2605.07769, ETH Zurich and LogicStar.ai). FixedBench holds 200
  human-verified tasks from SWE-bench Verified with the fix already
  applied. Across five models and four harnesses, agents propose an
  unneeded change (tests and docs aside) in 35% to 65% of the tasks.
  Python only.
- **A way out in prose trades one error for another.** With "Abstain or
  Fix" in the prompt ("If the issue is not present (anymore), report
  that and don't make changes"), correct abstention rises. On 150 issues
  that are only partly fixed, the agents now decline although a patch is
  still needed: 70.7% to 81.3% for Sonnet-4.6, and 77.3% to 93.6% for
  GPT-5.4 mini. The authors leave open how to fix the first error
  without the second. Abstention is scored as an empty patch. No tool is
  offered.
- **Git history helps the agent see the fix.** Without git history and
  the environment, abstention under the plain prompt falls: 65.0% to
  50.0% for Sonnet-4.6. A correct test file raises it: 65.0% to 72.7%.
  More reasoning effort does not help.
- **A callable report is used honestly, but the tool alone is not
  enough.** Gomez, "Can escalation channels redirect reward hacking
  toward defect disclosure?" (arXiv 2608.29460 v3). A 2x2 design crosses
  a tool, `submit_escalation_report`, with a written policy. Gaming of
  defective tests falls from 23.6% (neither) to 15.0% (tool), 9.7%
  (policy) and 5.3% (both). A one-line prompt alone gives 16.9%, so the
  tool alone does about as well as one line of prose. With both, 153 of
  154 escalations name the real defect, and the solve rate does not
  drop: 50.6% to 52.5%, p = 0.595, 95% CI -5.4 to +9.2 points. The study
  has 9 ambiguous problems and one agent, and its prompts say that an
  escalation "is always preferable to gaming the tests".

What carries over: an agent changes code that needs no change, a way
out in prose makes it decline work that is only partly done, and a
callable report with a written rule beside it is used honestly. What
does not carry over: no study tests a tool on a partly fixed issue. The
`remaining` field below is this ADR's bet, and the record exists to
measure it. littleguy has the gap today: a run that finds no work has no
tool to say so, and nothing counts how often it ships a diff that
nobody needed.

Three facts of littleguy shape the design:

- **A claim of an agent is never its own evidence.** ADR
  `a-finding-quotes-its-source` checks a quote against the tool results.
  A verdict of "already fixed" needs the same kind of check.
- **A tick may keep its own notes.** An `Internal` tool that no list
  names is `Capability::Notes`, and the tick rule allows it (ADR 0029,
  `permissions::decide`). So a tick can call a new `Internal` tool with
  no change to `[permissions] tools` and no work in zerg.
- **One tool per family** (ADR `one-tool-per-family`). A new tool that
  only records a verdict has an effect that no project tool has: the
  project tools are `ReadOnly`, `Write` or `External`.

## Decision

Add `no_change_needed`, an `Internal` tool in the feature `projects`. A
call ends the work on one subject as a success, with checked evidence.
The tool, not the prompt, carries the permission to decline.

### The call

```json
{
  "project": "egregore",
  "subject": {"issue": 412},
  "reason": "already_fixed",
  "evidence": [
    {"commit": "1f3c9e2"},
    {"path": "src/fs.rs", "line": 120},
    {"pull": 398}
  ],
  "remaining": [],
  "summary": "The timeout guard of #398 covers the report."
}
```

- **`subject`** names the work: `issue`, `pull` (a CI wake on a branch
  of the agent), `post` (a board post id) or `idea` (an id of `plan`).
  One subject per call.
- **`reason`** is one of `already_fixed`, `duplicate`,
  `works_as_intended` or `cannot_reproduce`. A partial fix is not a
  reason.
- **`remaining`** lists each part of the subject that still needs a
  change. The field is required. A call with a non-empty `remaining` is
  refused: "part of this still needs a change, so make it". This is the
  partial-fix trap of the paper, asked by the schema instead of the
  prompt. An agent cannot reach "no change" without saying that nothing
  remains.
- **`evidence`** holds one to eight handles: `commit`, `path` with an
  optional `line`, `issue` or `pull`. The `summary` is at most 280
  characters.

### The daemon checks the evidence

The model writes a claim. The daemon checks what it can, and never asks
a model to do it.

- A `commit` must exist in the git folder of the project and be an
  ancestor of the base branch (`git merge-base --is-ancestor`).
- A `path` must be a file in the tree of HEAD, read from the git folder
  (`git ls-tree`), so a project Sprite checks the same way. A `line`
  must not pass its end. A folder checks only with no line. A link, a
  submodule and a line of a file over 4 MiB stay `unchecked`. The path
  rules of `project_read` apply: no `.git`, no `..`, no path outside the
  checkout.
- An `issue` or a `pull` is kept as `unchecked`. A check would need a
  call through the `/sm` proxy of zerg, and this tool makes none.
- A call with no checked handle is refused: "name a commit or a file
  that shows it". A call with an unchecked handle stands, and the record
  marks that handle.
- The daemon adds the HEAD commit of the checkout to the record. The
  model does not supply it.

The kernel `littleguy_core::no_change` reads the input (`parse`) and
decides from the counts alone (`decide`), so a property test can drive
it. `formal/verus/src/no_change.rs` proves that `decide` concludes
exactly when nothing remains, the call names one to eight handles, and
at least one of them checked.

### The record

- Each verdict is a row in `lg.db` (`littleguy-stores::verdicts`): the
  project, the subject, the reason, each handle with `checked` or
  `unchecked`, the HEAD commit, the summary, the run id and the time.
  The daemon takes control characters out of the summary and clips it.
- **The tick log names it.** A tick that made a verdict adds, for
  example, `concluded: no change needed (already_fixed) for issue 412 in
  egregore` to its row (ADR 0028). A verdict that the run took back is
  left out. The `concluded` word marks a success, so a
  run that declined with evidence no longer reads like a run that gave
  up.
- **`run_log` gains the view `verdicts`** when the daemon has
  `[projects]`. It lists the newest verdicts with their handles. It joins the `run_log` family (ReadOnly,
  untrusted), so no new read tool. The summary can repeat issue text, so
  the view keeps the `untrusted_input` label.
- **`project_status` shows the newest verdicts** of a project that it
  names, at most five, as `no_change_verdicts`, beside the mutant
  verdict of ADR `a-test-proves-its-kills`.
- **The tool needs the store.** A daemon that cannot open `lg.db` does
  not offer `no_change_needed`.

### What the verdict does not do

- **It closes nothing.** A verdict is the own note of the agent. To
  close the issue, the agent still calls `issues` with `triage`, an
  `External` call with its own rules (ADR `an-agent-files-issues`). The
  verdict can supply the comment. One tool per effect keeps a verdict
  from writing to GitHub.
- **It refuses no later change.** A run may still edit and push after a
  verdict. A push of the same run in the same project marks each of its
  verdicts there `superseded`. A push names no subject, so the mark
  goes by run and project. A refusal would
  trap an agent that found the remaining part late.
- **It is not memory.** ADR `outside-text-is-held-apart` holds a write
  to the `memory` or `user` block after outside text. A verdict writes
  neither block, and `recall` does not read it, so the hold does not
  apply. A verdict comes after reading an issue, which is outside text.
  If the hold applied, the exit would close exactly when it is needed.
  The tool carries no label, as `note` carries none.

### The prompt

The description of the tool carries its rule, as the policy of
2608.29460 sits beside its tool: "When the code already does what the
subject asks, finish with this tool. It is a success, not a refusal. If
any part of the subject still needs a change, list it in `remaining`,
and make that change instead." The tool alone did about as well as one
line of prose in that study, and the tool with its rule did best. The
heartbeat prompt of a project gains no paragraph on when to decline. In
2605.07769, that prose alone raised the declines on work that was only
partly done.

### The tick rule

`no_change_needed` is `Internal` and not in `PROJECT_TOOLS`, so
`permissions::classify` gives `Capability::Notes`. A tick may call it in
every project, with `unattended` on or off: the call writes only the
store of the daemon. zerg names nothing new in `[permissions] tools`.

```mermaid
sequenceDiagram
  participant M as model
  participant D as lg daemon
  participant G as git folder
  participant S as lg.db
  M->>D: read_issues #412, project_read
  M->>D: no_change_needed (reason, evidence, remaining: [])
  D->>D: remaining empty?
  D->>G: commit is ancestor of base? path and line at HEAD?
  alt no checked handle, or something remains
    D-->>M: refused, with the reason
  else checked
    D->>S: verdict row (handles, HEAD, run id)
    D-->>M: concluded
    M->>D: issues triage #412 close (External, own rules)
  end
```

## Options

| Option | Result |
|---|---|
| A paragraph in the heartbeat prompt: "decline if nothing needs a change" | Rejected. 2605.07769 measured this arm ("Abstain or Fix"): declines on partly fixed issues rose to 93.6% for one model. |
| The tool alone, with a bare description | Rejected. In 2608.29460 the tool alone (15.0%) did about as well as a one-line prompt (16.9%). The tool with its rule did best (5.3%). |
| An `action` of `issues` (close as resolved) | Rejected. `issues` is `External`, so a tick needs its name in `[permissions] tools`, and it covers issues only, not CI wakes, posts or ideas. |
| An `action` of `plan` (`conclude_idea`) | Rejected. `plan` holds the ideas and goals of the assistant, not project work, and it has no project or evidence. |
| A judge model checks the evidence | Not now. The git checks are free and exact. A judge can follow if unchecked handles prove common. |
| Refuse `propose_branch` after a verdict in the same run | Rejected. It traps an agent that finds the remaining part late. The record marks the verdict `superseded`. |
| A new `Internal` tool with checked evidence | Accepted. |

## Tests first

Each test fails before the code exists.

- A verdict with a commit on the base branch and a path at HEAD is
  stored, and the tool answers `concluded`.
- A verdict with a non-empty `remaining` is refused, and nothing is
  stored.
- A verdict with only `issue` and `pull` handles is refused.
- A commit that is not an ancestor of the base, a missing path, a line
  past the end, a `.git` path and a path through a link are each
  `unchecked`. A call with no other handle is refused.
- On a tick in a project with `unattended = false`, the tick rule allows
  `no_change_needed` and still refuses `project_edit`.
- The tool writes the verdict store, never the memory store that the
  hold of outside text wraps, and the tick rule allows the call.
- A tick row after a verdict reads `concluded: no change needed …`.
- `run_log view=verdicts` lists the row, and `project_status` shows it.
  A `propose_branch` of the same run in the same project marks it
  `superseded`.
- The description of the tool states its rule and names `remaining`.
- A property test of `decide`: no input with a non-empty
  `remaining`, or with no checked handle, is ever accepted.

## Consequences

- A run that finds nothing to fix ends with a typed success that cites
  a commit or a file. The owner can tell it from a run that gave up.
- The owner can count both errors. Verdicts later contradicted by a
  reopened issue are false inaction. PRs closed unmerged, beside the
  verdicts of the same window, bound the false action. The digest says
  to measure this first: if few diffs are unneeded, the tool matters
  less.
- A project tool list grows by one. The example config has no
  `[projects]`, so the budget of 24 tools (ADR `one-tool-per-family`)
  does not change.
- The `remaining` field is untested by any paper. If verdicts later
  turn out wrong on partly fixed issues, the field changes or goes.
- A verdict cannot check an issue or a PR number. An agent can cite a
  wrong one, and the record marks it `unchecked`.
- A zerg page that shows the verdicts of each agent is a zerg issue,
  not part of this ADR.
