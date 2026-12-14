# ADR: A failed call is a dated note

## Status

Accepted, 2026-12-13. Mark asked for it after a coding agent stopped
opening its own draft PRs.

## Context

A coding agent on zerg called `open_pr`, and GitHub answered 403. The
cause was in zerg: its proxy sent no User-Agent. The agent wrote the
failure in its notes, and asked the owner to open each PR by hand. zerg
fixed the proxy (zerg#199). The next tick of the agent pushed a branch,
read its note, and never called `open_pr` again.

The agent saw no change. Its build, its config and its tools stayed the
same, because the fix was outside the agent. So a note that names the
build or the config it was written on cannot tell when it goes stale.

## Decision

- A model wrapper, `stale_notes`, adds the rule to the system text of
  each model request, just before the memory snapshot, so the rule stays
  in the frozen, cached prefix. A request with no snapshot gets the rule
  as a system message after its leading system messages. It says that a note of a failed, refused or missing tool
  records one past attempt. When a task needs the tool, the agent calls
  it once before it relies on the note, then updates the note with the
  date and the result.
- The system prompt (or the prompt of a pass) stays first, so code that
  reads the first message to tell a pass from a turn still works. The
  text never changes, so a provider cache keeps it in the prefix.
- The rule names no tool, so a build without a feature still reads true.
- The feature `stale-notes` holds it, on by default (ADR 0026).

## Consequences

- An agent tries a tool again after an outside fix, with no mark to
  compare.
- A tool that still fails costs one more call each time a task needs it.
  The tool answers fast, and the agent updates its note each time.
- The rule does not let a tick call a tool that the tick rule refuses.
  The policy still decides each call.
