---
status: done
---

`lg run <task>`: one task in its own process, then exit, for a harness
such as Harbor. It runs on a fresh database in a private temp folder,
waits out a model retry, caps the task with `--timeout`, writes the
trajectory with `--trajectory`, refuses each config section whose service
it never starts, and says how the task ended in its exit status
([ADR: One task from the command line](../adr/one-task-from-the-command-line.md))
