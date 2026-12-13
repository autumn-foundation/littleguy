---
status: planned
---

Put littleguy on the Harness Leaderboard. `lg run`, the host backend and
the trajectory are built
([ADR: One task from the command line](../adr/one-task-from-the-command-line.md)).
What remains to submit it: a versioned release of `lg` with a sha256 of
each file, built as a static musl binary so that any task image runs it
whatever its libc; the community manifest on the Space of the
leaderboard, with the `openai-chat` wire, the `key_env` of the meter key,
the config file of the README section "A coding harness in a container"
and an `effort_map` that maps `max` to `high`; a settings record of the
submission (the version, the config, the model and the effort); and a
light evaluation on a few tasks, paid by the owner, before the full run
