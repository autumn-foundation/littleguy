---
status: done
---

Fresh eyes before a PR: `review_change` gives the pushed head to four
reviewers with a fresh context (correctness, tests, safety, fit) and runs
`eg risk` on it. `open_pr` waits for the review, for three rounds at most,
and code writes the risk and the findings into the PR body
([ADR: Fresh eyes before a PR](../adr/fresh-eyes-before-a-pr.md))
