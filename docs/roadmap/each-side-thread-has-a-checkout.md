---
status: done
---

Each side thread that codes has a git worktree of the project, with a branch
of its own, so the threads and the main chat write one project at the same
time. An archive removes the checkout when no work is only there. A project
with its own Sprite keeps one work tree, which one conversation writes at a
time ([ADR: a littleguy has side threads](../adr/a-littleguy-has-side-threads.md))
