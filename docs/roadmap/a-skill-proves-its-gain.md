---
status: done
pr: 281
---

A skill proves its gain: `propose_skill` takes a null hypothesis and one
to five eval cases. The daemon runs each case at least five times with
the skill and five times without it, each a fresh read-only `lg run
--trial`, and a proved kernel accepts only a mean at least as high with
no trial past the margin. A no-gain draft closes into a log, and an
accepted skill keeps its evals for a re-run. A draft needs a do-no-harm
case, whose request differs from what the skill does by default
([ADR: a skill proves its gain](../adr/a-skill-proves-its-gain.md))
