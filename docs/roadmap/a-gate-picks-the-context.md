---
status: done
---

A gate picks the context: before each message op, a fast decision model
(the Jev model of TypeSafe, or a word gate with no network) answers one
yes or no question per skill and per catalog tool, coarse to fine. One
line under the clock line names the pieces that pass. `gate_log` records
which pieces the gate named and which ones the run loaded, per routing
fingerprint, and `run_log` shows the load rate
([ADR: a gate picks the context](../adr/a-gate-picks-the-context.md)).
