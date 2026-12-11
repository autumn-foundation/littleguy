---
status: next
---

A test proves its kills: a branch that changes tests runs a mutant gate.
The old and the new suite each run against the same mutants of the code
under test, offline in the sandbox, and a proved kernel passes the branch
only when it loses no kill and gains at least one. `open_pr` waits for
the verdict, the survivors go back to the agent, and a no-gain branch
goes to a log that the owner may open anyway
([ADR: a test proves its kills](../adr/a-test-proves-its-kills.md))
