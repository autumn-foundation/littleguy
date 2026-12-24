---
status: done
---

`lg` runs on Windows: `lg serve`, `lg chat` and the other commands talk over
a named pipe, the tests run on a Windows runner, and the release ships
`lg-x86_64-pc-windows-msvc.exe`. Running code stays off there at first
([ADR: lg runs on Windows](../adr/lg-runs-on-windows.md))
