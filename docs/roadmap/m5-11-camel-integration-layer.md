---
id: M5.11
status: done
---

Camel as the integration layer: `san-mateo:` steps in `to` that call a
provider with the stored credential, timer routes keyed by body, and
`direct:` routes with `tool` that the assistant calls as `call_route` or
`send_route` ([ADR
0055](../adr/0055-camel-routes-call-providers-through-san-mateo.md))
