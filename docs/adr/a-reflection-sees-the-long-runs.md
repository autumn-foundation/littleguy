# ADR: A reflection sees the long runs

## Status

Accepted, 2026-12-30. It amends ADR 0030.

## Context

The fleet made one skill draft in three days. `propose_skill` tells the
model to draft a skill "after a task that took many tool rounds". The model
reads that at the task, when its work is the task. The reflection is the
one moment that looks back, but its prompt lists only facts. A fact such as
"Mark likes tea" does not say that yesterday one task took 40 tool calls.

## Decision

The prompt of a reflection lists the longest runs behind its passes.

- **The runs are the episodes of the passes.** An episode holds the answer
  of one op. The daemon finds the turn in the transcript that ended with
  that answer, and counts its tool calls. The newest match wins, and one
  turn matches one episode. A turn that left the window is left out.
  The engine cuts the answer of an episode at 1,000 bytes, so a longer
  answer matches by its start.
- **It lists the three longest, with five tool calls or more.** The list
  names the count, each tool with its count, and the start of the answer.
  The answer is the assistant's own text. The message that asked is not in
  the list, because it can come from somebody else.
- **It asks one question.** Would a skill have made one of them shorter,
  and will such a task come again? Then draft it. When none repeats, draft
  none, because a poor skill makes an agent worse.
- **Only with skills on.** Without `[refine]`, the assistant has no
  `propose_skill`, so the prompt stays as it was.
- **It adds no wake.** A pass with no facts still wakes no reflection. The
  daemon reads the transcript only when it plans one.

A read of the transcript that fails logs a warning, and the reflection goes
out with no list.

## Consequences

- The prompt grows by at most four lines and a question.
- The gate of ADR `a-skill-proves-its-gain` still decides what the owner
  sees, so more drafts do not mean more poor skills.
- A table of the tool calls of each run would also cover the turns that
  left the window. It needs a write for each op, so it waits until the list
  proves useful.
