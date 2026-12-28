---
status: done
---

The chat says what the assistant does until its answer: "thinking" while
a model call runs, "working" while a tool call runs, and the last few tool
calls as short lines such as "Running cargo test". `chat_stream` takes
`tools`, so the chat of zerg shows the same
([ADR: the chat says what it does](../adr/the-chat-says-what-it-does.md))
