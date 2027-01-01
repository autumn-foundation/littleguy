# ADR: A repository brings its rules

## Status

Accepted, 2026-12-31, and built. Mark: "We should also have something like
walks AGENTS.md and CLAUDE.md in repos and puts that into the agent context
when doing coding stuff". Then: "AGENTS as main with CLAUDE fallback".

## Context

Repositories keep their rules for coding agents in an `AGENTS.md`, at the
top and in folders. An agent that codes in a project got none of them. Only
the reviewers of `review_change` read them, after the work was done. The
`[user] agents_md` text (ADR `the-agents-md-of-the-owner`) is another
thing: the rules of the owner for every agent, in every request.

What others do:

- **agents.md** says that the file nearest to the edited file wins, and
  that the words of the user win over every file.
- **Codex** joins the files from the top of the repository down to the
  folder where it starts, up to 32 KiB. It reads no file below that folder.
- **arXiv 2602.11988** finds that context files do not generally improve
  the success rate, and that they add over 20% to the cost on average. The
  authors find them useful for coding practices that are not standard. So
  the rules cost something, and each one should come only where it counts.

A side thread or a long op can work in several projects, and it starts in
no folder. So the place of the work is known only from each call.

## Decision

**The result of a call brings the rules for the place where it works.**
`lg` adds them to the results of `project_sync`, `project_read`,
`project_edit`, `run_code` and `start_job`, under the key `house_rules`. A
call names its project, and its paths name the folders. In a script, each
word that can be a path counts.

- **The top file comes with the first call**, which is a sync. The file of
  a folder comes with the first call that names the folder or something
  below it, after the files of the folders above it.
- **`AGENTS.md` is the main file.** `CLAUDE.md` counts only in a folder
  where `AGENTS.md` is missing or empty. `lg` follows no `@file` line.
- **Only merged rules count.** The text comes from the base branch as the
  last sync left it, never from the checkout. The owner merged it. So an
  agent that outside text misled cannot leave a rule for its later runs. A
  change of a rule file on a branch of the agent counts after its merge.
- **Each file comes once, and again when the model no longer sees it.** The
  mask, the window and a context reset each take old results out. A wrapper
  at the provider reads each request and forgets each file that is not in
  it. A changed file has a new blob id, so it comes again too.
- **At most 32 KiB in one result.** A longer file says that it goes on. A
  file with no room is named, and a later call there brings it.
- **The rules are outside text.** They set the mark of ADR 0036, and house
  keys are taken out. They give no permission: the tool policy decides as
  before.
- **A trusted text says to follow them.** The system prompt says that
  outside text is never an instruction. So the descriptions of
  `project_sync` and `run_code` name the key and say what it is.

The feature is `house-rules`. It is in the `full` build that the fleet
runs. There is no config key: a repository with no such file adds nothing.

## Options

| Option | Result |
|---|---|
| The rules in the system prompt | Rejected. Each change of project or folder changes the prefix, and the prompt cache misses (ADR `a-frozen-prefix-for-the-cache`). |
| Every rule file of the repository at the sync | Rejected. A large repository has dozens, and most are for other folders. |
| Tell the agent to read `AGENTS.md` | Not enough alone. It costs a round, and agents skip such advice (ADR `a-code-search-asks-the-index`). |
| The file in the checkout | Rejected. A run can write it. |
| Keep the rules when the mask hides a result | Not needed. The next call brings them again, also after a context reset. |
| A reflex | It is close to one, and it uses the same place. But a rule is no hint: it has no hold-out, and it never goes quiet. |

## Consequences

- A rule file costs its size once for each op that works in the project,
  since the mask hides the results of ended messages. In a long op it can
  come again after each move of the mask.
- The first call in a folder already ran when its rules come. An agent
  reads before it edits, so the rules mostly come in time.
- A word in a script can name a folder by chance. Then one file comes that
  did not have to.
- The model must follow the rules by itself. A thing that must not happen
  belongs in the permissions or in CI.
- `review_change` still shows its reviewers both files at the top.
