# ADR: Fresh eyes before a PR

## Status

Accepted, 2026-12-30, and built. Mark asked for it: "we should add two more
things to coding agents and sessions: 1. subagent fresh context code review
from different angles 2. eg risk", and then "the eg risk should get stamped
on the PR". It amends ADR `coding-in-a-project`.

## Context

A coding agent pushes a branch and opens its PR in the same conversation
that wrote the code. Nothing reads the change before a person or Codex
does. The agent can read its own diff again, but it reads it with the plan
that produced it, so it checks the code against its own idea of the task.

A person who opens the PR list also sees no difference between a typo and a
change to a function that 60 others call. egregore answers that:
`eg risk --range A..B` compares the size of a change with the past changes
of the repository, names the public items and the widely called functions
that it touches, and lists the tests that reach them.

Coding sessions and the zerglings run on the same `lg`, with the same
project tools. So one place serves both.

What was measured on 2026-12-31, on four cores, with the edge build of `eg`
and with the change of egregore that leaves out the calls that `eg risk`
never reads. Both give the same answer:

| Repository | Memory before | Memory after | Time after |
|---|---|---|---|
| littleguy | 1.1 GB | 0.7 GB | 17 s |
| zerg | 0.8 GB | 0.5 GB | 19 s |
| autumn-harvest | 9.0 GB | 4.3 GB | 108 s |

A Sprite has 8 GB, so autumn-harvest fits on one only with that change, and
only while no large build runs beside it.

## Decision

### One tool before `open_pr`

`review_change {project, topic}` reviews the pushed head of a branch. It
waits for the result, so it works the same in the main chat, a side thread,
a coding session and a heartbeat, and needs no wake. It must end before the
ten minutes that the engine gives a tool call: a reviewer has 8 minutes,
and `eg` has 5.

It changes nothing outside the store of `lg`, so it is `ReadOnly`, and a
heartbeat may call it. Its answer is outside text (`untrusted_input`).

### Four reviewers with a fresh context

Each reviewer is a model conversation of its own, with the model of the
assistant. It gets the commit messages, the file list and the diff. It gets
no transcript, plan or note of the author. The four run at once and do not
see each other:

- **Correctness**: does the code do what it says, in each case?
- **Tests**: would they fail if the change were wrong?
- **Safety**: outside input, secrets, crashes, old data, growth.
- **Fit**: the rules of the repository (`AGENTS.md`, `CLAUDE.md`), its
  patterns, leftovers, docs and public interfaces.

A reviewer reads more at the head commit with three tools: a file, a plain
text search and the diff of one file. They read git objects, so they work
for a project on its own Sprite, and nothing on that Sprite can change what
a reviewer sees. A reviewer cannot write, run code or reach the network. An
order hidden in the change reaches a model that can only answer.

`lg` drops a finding on a file that neither the head nor the fork point
holds, and hides each house key in what a reviewer reads.

The engine has `delegate` and `agent_sweep` for child runs. Neither fits: a
running tool cannot start one, and `lg` must know that the review ran, on
which commit, whatever the model does. A direct loop over the model gives
code the last word. Its spend shows in the traces, as that of the council.

### Findings are advice, the review is not

`open_pr` refuses a branch whose head no reviewer read. It never refuses
for a finding: a reviewer can be wrong, and the author has read the whole
task. The kernel `change_review` holds the rule, and Verus proves it:

- a branch with no review never opens;
- a push after a review needs another one, because a fix can hold a bug;
- after three rounds the branch opens, and the PR says that its last commit
  had no review;
- each refusal leaves a review to ask for, so there is no dead end.

Three rounds is the rule of Mark for Codex: what a fourth round would find
goes in an issue. The PR closes the rounds, so a later change under the
same branch name starts again. The same head gets the same review back and
spends nothing. Two conversations that ask for the same branch at once take
turns, so one review serves both.

A model that is down does not hold work back either. The review then counts
with no reviewer, and the PR says so.

### `eg risk` beside `lg`

`lg` runs `eg risk` on the range from the fork point to the head while the
reviewers read. The program is `eg` beside `lg`, or on the PATH. zerg puts
it there. It gets an empty environment, a small repository that borrows the
objects of the project, and the lowest priority.

`lg` stops it when the machine has less than 1 GB of memory free, because a
Sprite that runs out restarts and takes the conversation with it. One run
goes at a time. A missing, slow or hungry `eg` gives "not measured" with
the reason, never a refusal.

### Code writes the stamp

When the PR opens, code adds the risk and the review under the text of the
agent: level, score, size, reasons, tests to run, and each finding by title
and place. No model writes that part, and the agent does not have to
remember it. It names the commit that was measured. Every name and title is
in a code span, so none of them mentions a person or closes an issue.

The stamp is for the person who reads the PR. It is not a merge ticket: the
agent may edit the text of its own draft, and a later push does not change
the stamp. A rule that merges on a low risk must measure the head itself.

### Settings

`[projects.review]` holds `on` and `risk`, both true by default. The cargo
feature is `change-review`, in `full`.

## Not chosen

- **A runner in the background, as the mutant gate has.** A mutant run takes
  an hour. A review takes minutes, and the agent acts on it at once.
- **`eg risk` on the shared index Sprite.** It needs a new route in
  `eg serve`, and the index is short of memory already.
- **A reviewer on the project Sprite with `run_code`.** The Sprite holds the
  files of the author, so its state is not the change.
- **A limit on spend.** The rounds end by rule, and no other cap is needed
  (ADR 0034).

## Consequences

- Each PR costs at least four model conversations more. The four requests
  start with the same text, so a provider that caches a prefix reads it
  once.
- `open_pr` comes some minutes later than before.
- The stores move to schema 55. An older `lg` does not open them after that.
