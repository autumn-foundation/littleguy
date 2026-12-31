---
status: planned
---

Low-risk pull requests merge themselves on green. A trial comes first, and it
merges nothing: `.github/workflows/merge-trial.yml` stamps each pull request
with the status "eg risk (trial)", which says whether it would merge or wait
for the owner, and why. `cargo xtask merge-trial` of egregore decides, with
`eg risk` and the categories in `.github/merge-trial.toml`. The owner compares
the stamps with what happened after two weeks, and then decides on real
merges. The ADR `low-risk-prs-merge-themselves` in egregore has the rule and
the numbers.
