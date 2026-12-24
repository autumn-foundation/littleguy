---
status: done
---

Heartbeat news reaches a chat: `[heartbeat] deliver = "discord:<id>"` or
`"slack:<id>"` writes the news of a tick to the owner as a direct message,
once, and the web chat keeps it too. A brief or a heartbeat that came due
while `lg serve` was down now reaches its chat as well. The
`heartbeat-chat` cargo feature, a Verus-proved kernel in
`littleguy_core::tick_target`, issue #42
([ADR: heartbeat news reaches a chat](../adr/heartbeat-news-reaches-a-chat.md)).
