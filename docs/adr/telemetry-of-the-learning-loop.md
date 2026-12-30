# ADR: Telemetry of the learning loop

## Status

Accepted, 2026-12-30. Mark asked for telemetry on the council and refine
sessions. It extends ADR `the-four-golden-signals`.

## Context

A council vote and a refine run each make model calls, and the backend
shows them as plain `chat` spans. Nothing says which proposal the council
read, how it ended, or how many tries a refine run took. No metric counts
the reflections that ran, or the skill drafts that the tool refused.

## Decision

| metric | labels |
|---|---|
| `lg.council.decisions` | `lg.proposal`: `goal`, `skill`, `script`; `lg.outcome`: `accepted`, `declined`, `escalated` |
| `lg.council.votes` | `lg.proposal`; `lg.vote`: `accept`, `decline`, `failed` |
| `lg.refine.runs` | `lg.outcome`: `stored`, `kept`, `failed` |
| `lg.reflections` | `lg.outcome`: `planned`, `ran`, `nothing_learned`, `pass_failed` |
| `lg.skill.proposals` | `lg.outcome`: `drafted`, `refused` |

- A span `council` holds the votes of one proposal, and a span
  `refine propose` holds one refine run. Their `chat` spans are children.
  They carry the kind, the outcome and the counts of the votes or the
  attempts.
- A span `reflection` marks each plan, with the count of the passes, the
  facts and the long runs.
- A vote whose model call failed counts as `failed`, not as `decline`. The
  council still reads it as a decline.
- No text, name or id of a proposal is a label or an attribute, as in ADR
  `opentelemetry`.

## Consequences

- `ran` below `planned` over a week shows reflections that did not run. A
  second plan for the same tick counts again, so one night proves nothing.
- `lg.skill.proposals` tells an agent that never tries from one that the
  checks refuse.
- `lg.skill.verdicts` still counts the end of the evals of a draft.
