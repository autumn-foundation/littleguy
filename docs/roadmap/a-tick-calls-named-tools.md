---
status: done
pr: 189
---

A tick calls the tools that the owner names: `[tools.tick_calls]` lets a
heartbeat call named tools, such as `fleet__fleet_chat` or
`board__board_post`, up to a cap of calls in a day. A coordinator then
nudges its children on a tick ([ADR](../adr/a-tick-calls-named-tools.md))
