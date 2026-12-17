---
status: planned
---

A project runs on its own Sprite: on a Sprites 2 fleet, each project of
an agent gets a project Sprite that zerg makes, with no key, no store and
no token, and the package registries as its only network. `run_code` in
a project, `project_read`, `project_edit` and the new checkpoint tools go
there through zerg, unasked. Git, the edit kernel and the checks of
`propose_branch` stay in `lg`. It needs neither read-write binds in the
engine nor toolchain presets
([ADR: A project runs on its own Sprite](../adr/a-project-runs-on-its-own-sprite.md))
