---
status: planned
---

A prompt edit proves itself: prompt cases with a fixed train or held-out
side, from the owner and from replies the owner marks wrong. `lg refine
optimize` runs the base on train cases, diagnoses the worst trajectories
into hypotheses, writes one overlay per hypothesis, screens on train and
decides on held-out cases with a proved kernel (`gain` or `trim`). A
model change measures the active edit again. The owner activates
([ADR: A prompt edit proves itself](../adr/a-prompt-edit-proves-itself.md))
