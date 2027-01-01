---
status: done
---

`run_code` and `start_job` take `workspace`, the files and folders that go
with the code. A workspace that outgrew the sandbox no longer makes each
call fail
([ADR: A run brings the files it needs](../adr/a-run-brings-the-files-it-needs.md)).
