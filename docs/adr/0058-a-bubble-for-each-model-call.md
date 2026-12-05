# ADR 0058: A bubble for each model call, and a hook that streams

## Status

Accepted, 2026-12-05. Milestone M5.14. Mark asked for it on 2026-12-05:
the zerg chat is poor, and the littleguy chat writes the text of a new
model call over the text of the last one.

## Context

One answer can take many model calls. The model writes "Let me look",
calls a tool, and then writes again. Each new call sends a `restart`
piece. Before this ADR, the web chat had one markstream container for the
whole answer. A `restart` became a `replace` with empty text, so the next
call cleared the bubble and wrote over it. The owner saw text appear,
vanish and come back as other text in the same place. On a reload the
history showed each text as a turn of its own, so the live chat and the
history did not agree.

zerg forwards an owner chat through `POST /hooks/owner` (ADR 0051). That
hook refused `chat_stream`, so zerg waited up to five minutes for one JSON
answer and showed nothing while the model ran.

## Decision

- **Each model call that writes text gets a bubble.** The answer stream
  keeps the markstream events (`chunk`, `replace`, `done`, `error`) and
  adds one: `step`. It makes the open bubble final and opens the next.
  A call that writes no text, such as a call of a tool only, gets no
  bubble. The kernel is `Steps` in `web/pages/answer.rs`.
- **The reply takes the place of the last bubble.** The reply is the text
  of the last call. When the last call wrote nothing and the reply repeats
  the bubble before it, the empty bubble goes. Any other answer is a note,
  such as a call that waits for an approval. A note gets a bubble of its
  own, so it never hides the text of the model.
- **The chat script owns the stream.** `POST /chat` answers with a
  `div.answer` that names the stream URL and holds a `<template>` of a
  bubble. `chat.js` opens the `EventSource`, clones the template for each
  bubble, and drives it through the markstream handle (`append`,
  `replace`, `finish`, `fail`). markstream mounts nothing in a template,
  so no bubble opens a stream of its own. A reconnect never starts the
  answer again, as before.
- **The owner hook streams a `chat_stream`.** The answer is
  `application/x-ndjson` with the lines of the socket protocol: a piece
  line for each piece, then the response line. A status line ends it:
  `{"kind": "status", "next_wake_ms": ..., "waiting": ...}`. It says what
  the headers of a JSON answer say, because the headers of a stream go
  out before the chat books a timer. The message id of the caller keeps
  the op idempotent, as with `chat`.

## Consequences

- The live chat and the history now agree: one bubble for each text.
- zerg can stream a chat through the hook and show the same bubbles. An
  older `lg` still answers 400 to a `chat_stream`, so zerg falls back to
  `chat` on that answer.
- The stream protocol of the page has one event more than markstream
  knows. A page that mounts markstream on the stream URL itself ignores
  `step` and shows the text of each call in one bubble, as before.
