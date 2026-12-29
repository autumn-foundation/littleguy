---
status: done
---

A side thread can have a project Sprite of its own, so two threads code in one
project at once. The end of a job and a failed check wake the thread that did
the work, and its spans name the session
([ADR: A side thread can have a project Sprite of its own](../adr/a-thread-with-its-own-sprite.md)).
