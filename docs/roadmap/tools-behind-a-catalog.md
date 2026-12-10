---
status: done
pr: 265
---

Tools behind a catalog: each model call sends only the core tools and
three meta tools, `discover_tools`, `describe_tool` and `execute_tool`.
A model lens unwraps each `execute_tool` call before the engine. The
engine then checks the effect, the labels, the approvals and the tick
caps of the inner tool. The tools block stays the same when an MCP server
adds tools ([ADR: tools behind a catalog](../adr/tools-behind-a-catalog.md)).
