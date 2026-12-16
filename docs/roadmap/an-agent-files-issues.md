---
status: done
---

An agent files issues: `read_issues` (list, one issue with its comments,
labels, milestones) and `issues` (`action`: open, comment, triage with
labels, milestone and state) on each project, through the `/sm` proxy of
zerg, so a QA agent files bugs and a coding agent picks them up
([ADR: An agent files issues](../adr/an-agent-files-issues.md))
