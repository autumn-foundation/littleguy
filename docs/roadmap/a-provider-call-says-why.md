---
status: done
---

Each provider call through a San Mateo grant says its goal, the task of the
run, and its intent, what the call is for. San Mateo writes both to the
call log. `api_get` and `api_send` take an optional `intent`, and
`[san_mateo] require_purpose` makes the grant of lg refuse a call with no
purpose ([ADR: a provider call says why](../adr/a-provider-call-says-why.md)).
