---
status: done
---

Jobs run on the host backend: an agent on a Sprite runs `cargo test` in
a checkout as a background job, under the approval of `run_code`
([ADR](../adr/jobs-run-on-the-host.md)).
