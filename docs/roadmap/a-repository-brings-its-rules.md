---
status: done
---

The rules of a repository reach the agent that codes in it. The first call
on a project brings the `AGENTS.md` at its top, and the first call in a
folder brings the one of that folder. A folder with no `AGENTS.md` can have
a `CLAUDE.md`. The text comes from the base branch, so only merged rules
count ([ADR](../adr/a-repository-brings-its-rules.md))
