---
status: done
---

Project checks: `project_checks { project, topic }` reads the CI of a
branch `lg/<agent>/<topic>` through zerg, with the head from
`git ls-remote`, each check run, the annotations of each failed one and
the tail of its GitHub Actions job log, with house keys taken out. A CI
wake of zerg names it, and the fix goes through `project_sync`,
`project_edit` and `propose_branch` on the same topic (zerg ADR
`ci-wakes-its-agent`, [ADR: Coding in a project](../adr/coding-in-a-project.md))
