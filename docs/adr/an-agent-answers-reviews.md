# ADR: an agent answers the reviews of its PRs

## Status

Accepted, 2026-12-29.

## Context

A PR of an agent can open ready for review, and a review bot such as Codex
then reviews it (ADR `coding-in-a-project`, last amendment). The agent could
not read that review. So the owner carried each finding to the agent, and
each answer back. The owner wants an agent and a side thread to see the work
all the way through.

zerg opens the reads and the answers in its proxy, and wakes the agent on a
review (zerg ADR `reviews-wake-their-agent`). This ADR is the half of lg.

## Decision

**`project_reviews` reads the open PR of a topic.** It returns the threads
with no answer of the agent, the newest reviews with a text, and the
conversation. It is `ReadOnly`, and its result has the `untrusted_input`
label.

**It shows Apps and members only.** On a public repository anyone can comment
on a PR. An App is there because an owner installed it. The tool counts all
other comments and shows none of their words.

**`answer_reviews` answers in the threads and in the conversation.** It is
`External` and belongs to the project capability, as `open_pr` does. So an
unattended run may use it only in a project with `unattended = true`. It
checks all answers of a call before it sends the first one.

**Each answer ends with the name of the agent.** The token of the owner signs
the call, so GitHub shows the owner as the author. The last line is the one of
an issue comment (ADR `an-agent-files-issues`). It also has two uses in code:
the tools see which threads have an answer, and zerg wakes no agent for the
words of an agent.

**A retry sends nothing twice.** The tool skips a thread where the agent spoke
last, and a conversation whose last comment is the same text.

**A review wake goes to the thread that pushed the branch.** The fleet wake of
zerg has a field `review` beside `check`: the repository, the branch, and
`last`. A thread that is archived or unknown leaves the wake to the main chat.
lg writes the text of the wake itself, for the same reason as for a failed
check.

**The last wake asks for no more fixes.** A review bot finds something new in
each push. zerg counts its rounds and sets `last` after three. Then the agent
files what is left as issues, answers, and tells the owner.

## Consequences

- No tool approves, resolves, edits, deletes or merges. GitHub resolves a
  thread through GraphQL only, which zerg does not open.
- An older zerg refuses the reads and the answers. The tools say so.
- An older lg refuses the field `review`. zerg then says to upgrade it.

## Alternatives

| Option | Result |
|---|---|
| More actions on `project_checks` and `issues` | Rejected. One is a read and the other writes to issues. A review has its own threads and its own rules. |
| Poll the PR on a heartbeat | Rejected. A review would wait for the next beat, and each beat would cost a turn. |
| Put the words of the review in the wake | Rejected. They are outside text, and the wake is the text of lg. |
