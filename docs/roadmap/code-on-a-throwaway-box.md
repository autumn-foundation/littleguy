---
status: done
---

`[sandbox] approve = "dangerous"` and `backend = "host"`: in a task
container that is thrown away after one task, `run_code` runs at once,
even after outside text, as a plain process of `lg` in a work folder whose
files persist, with the network and the full output of each call
([ADR: Code runs unasked on a throwaway box](../adr/code-runs-unasked-on-a-throwaway-box.md))
