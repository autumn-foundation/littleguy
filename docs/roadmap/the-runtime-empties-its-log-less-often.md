---
status: done
---

The runtime empties its log less often: the WAL of a runtime file may grow to
64 MiB, so a busy agent makes fewer full copies of gigabytes on its slow disk
([ADR](../adr/the-runtime-empties-its-log-less-often.md))
