---
status: done
---

The owner adds a script: an `add_script` owner request writes an accepted
script with no draft, and `replace` and the `sha256` of `retire_script`
are a compare-and-swap. zerg shares accepted scripts with it
([ADR: the owner adds a script](../adr/the-owner-adds-a-script.md))
