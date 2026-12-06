---
id: M5.19
status: done
pr: 178
---

Code with no network runs unasked: `[sandbox] files = "private"` gives
each process call a new root without the files of `lg`, and
`approve = "local"` lets such a call run with no wait ([ADR
0064](../adr/0064-code-with-no-network-runs-unasked.md))
