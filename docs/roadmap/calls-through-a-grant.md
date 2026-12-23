---
status: done
---

Each call of `api_get`, `api_send` and the Google tools goes through a San
Mateo grant, with San Mateo here or elsewhere. A run that no person watches
gets a grant that only reads. `[san_mateo] remote` takes `token_env`, a
grant token, and `[projects]` takes `git_token_env`
([ADR: calls through a grant](../adr/calls-through-a-grant.md)).
