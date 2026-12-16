---
status: done
---

A retried prompt run starts once. `prompt_optimize` takes a `key`. A second
request with the same key gets the first run, also after that run ends
(issue #313,
[ADR: a prompt edit proves itself](../adr/a-prompt-edit-proves-itself.md)).
