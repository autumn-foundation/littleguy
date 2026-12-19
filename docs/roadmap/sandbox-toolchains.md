---
status: done
---

`[sandbox] toolchains = ["rust"]`: `lg serve` finds the Rust toolchain of
its host at start, and gives each `run_code`, `run_script` and job call
its folders, its variables and a read-only mount of it. An owner, or
zerg, names the toolchain and no paths
([ADR: Sandbox toolchains](../adr/sandbox-toolchains.md))
