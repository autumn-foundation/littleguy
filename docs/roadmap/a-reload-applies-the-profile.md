---
status: done
---

A reload applies the profile: a new `system`, `window`, `tools` or other
profile section reaches the next message. The daemon sends the engine
`Control::ReloadProfile`, and `lg reload` names the section under
"applied". A paused assistant stays paused
([ADR 0018](../adr/0018-reload-the-config.md)).
