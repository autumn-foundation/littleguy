---
status: done
---

Mutants run in shards: the mutant gate of a branch runs on the project
Sprite, as background jobs of 8 mutants each. A restart goes on from the
shard that ran, `open_pr` never waits for the gate, and a wake tells the
agent of a run with no gain. Code writes each verdict into the draft PR of
the branch. A build that does not fit in the memory runs again without
default features, and its verdict says so. A project with no Sprite of its own runs no gate
([ADR: mutants run in shards](../adr/mutants-run-in-shards.md))
