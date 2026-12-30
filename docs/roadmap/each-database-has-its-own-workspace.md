---
status: done
---

Two databases in one folder, such as `lg run --db a.db` and `--db b.db`,
keep their own files. Each one has its own workspace folder. The files of an
install from before come along at the first start. Issue #678
([ADR: Each database has its own workspace](../adr/each-database-has-its-own-workspace.md)).
