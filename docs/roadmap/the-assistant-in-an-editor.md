---
status: planned
---

The assistant in an editor: `lg acp` speaks the Agent Client Protocol on
stdio for Zed and other ACP editors, as one more channel of the owner. It
reaches `lg serve` over its socket or a Sprite through zerg, streams tool
calls, maps approvals to permissions, and gives an editor op
`editor_read` and `editor_edit` on the files of the editor ([ADR: The
assistant in an editor](../adr/the-assistant-in-an-editor.md))
