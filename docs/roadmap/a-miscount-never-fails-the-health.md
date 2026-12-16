---
status: done
---

A memory whose version counters disagree after a replay still answers
`lg memory` and the memory page of zerg. The health marks the whole and
delta counts as miscounted (issue #228), and every other count stays
([ADR: a miscount never fails the health](../adr/a-miscount-never-fails-the-health.md)).
