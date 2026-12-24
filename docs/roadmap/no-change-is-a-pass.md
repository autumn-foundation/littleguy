---
status: done
pr: 526
---

No change is a pass: `no_change_needed`, an `Internal` project tool that
ends the work on an issue, CI wake, board post or idea as a success when
nothing needs a change. The daemon checks its commit and file evidence
against the checkout, refuses a call that leaves part of the subject
open, and the tick log and `run_log view=verdicts` record it
([ADR: No change is a pass](../adr/no-change-is-a-pass.md))
