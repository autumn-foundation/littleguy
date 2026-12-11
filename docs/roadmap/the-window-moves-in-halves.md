---
status: done
---

The window moves in halves: the default window holds 80 messages, and the
head of the window jumps by about half of it when the engine drops the
anchor, not at each message. So the conversation reads from the provider
cache across most messages. `steady_window = false` sends the whole window
each time
([ADR: the window moves in halves](../adr/the-window-moves-in-halves.md)).
