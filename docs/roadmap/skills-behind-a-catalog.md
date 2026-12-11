---
status: done
---

Skills behind a catalog: the skill listing in the system prompt keeps only
the core skills (`[skills] catalog_keep`), and `discover_skills` finds the
others. `load_skill` reads one as before. A new skill then leaves the
system prompt byte for byte as it was, and the prompt cache holds. The
meta tools of the tools catalog now join even when it has no tool, so the
first MCP server changes no tool either
([ADR: skills behind a catalog](../adr/skills-behind-a-catalog.md)).
