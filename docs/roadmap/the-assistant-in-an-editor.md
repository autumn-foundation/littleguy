---
status: done
---

The assistant in an editor: `lg acp` speaks the Agent Client Protocol on
stdio for Zed and other ACP editors, as one more channel of the owner. It
reaches `lg serve` over its socket or a Sprite through zerg, streams tool
calls, maps approvals to permissions, and gives an editor op
`editor_read`, `editor_edit` and `editor_run` on the files and terminals
of the editor. A cancel stops the op (`editor_stop`), and `lg acp --run`
gives each session a fresh assistant ([ADR: The
assistant in an editor](../adr/the-assistant-in-an-editor.md))
