---
status: done
---

A lesson draft of zerg proves its gain as a skill draft does. zerg sends
`run_lesson_evals` with the cases and two `_meta` maps, and each trial
passes the map of its arm to the MCP calls with `lg run --trial
--mcp-meta`, so the gateway of zerg serves the lesson to one arm only.
zerg reads the verdict with `lesson_evals`
([ADR: lessons prove their gain](../adr/lessons-prove-their-gain.md))
