# ADR: The chat says what it does

## Status

Accepted, 2026-12-27. Mark asked for it on 2026-12-27: one "is thinking"
bubble covers the model, the tools and the work, and tells him little. The
zerg ADR of the same name is the other half.

## Context

The chat page shows three dots and "is thinking" from the send to the
first text. A tool call can run for minutes in that time. After a first
sentence, such as "Let me look", the dots were gone, and the page showed
nothing at all while the tool ran.

lg knows each tool call as it starts and ends. ADR
`the-assistant-in-an-editor` wraps each tool and sends a tool piece to the
live taps. Only an editor got it.

## Decision

- **Thinking or working.** The page says "is working" while a tool call
  runs, and "is thinking" in the rest of the time. The status goes while
  text comes. It shows again after two seconds with no new text.
- **The last four tool calls show, one line each.** A line has a mark for
  a call that runs, one that ended and one that failed. A count stands for
  the earlier ones. The lines go when the answer is there. The tick log and
  the history keep the record.
- **lg writes the line.** `littleguy-core::activity` turns a call into
  words, such as `Running cargo test` or `Editing a.rs and 2 more files`.
  A tool that it does not know, such as one of an MCP server, shows its
  name. The model writes no summary, so the line costs no token. zerg and
  the page of lg show the same words.
- **A caller asks for the tool lines.** `chat_stream` takes `tools`. An
  older zerg reads a line that it does not know as the answer, which ends
  its stream. So lg sends tool lines only on request. An older lg ignores
  the field, and its chat shows "is thinking" as before.
- **No argument and no result goes to a chat page.** The piece for a page
  has the line, the phase and the key of the call. Only an editor gets the
  arguments and the result. The line holds one short argument, such as a
  path or the first line of a script, as the history of the owner does.
- **The tool pieces are no longer a part of the `acp` feature.** Each build
  has the chat page, so each build has the pieces. The stop of an op stays
  behind `acp`.

## Consequences

- A tool piece is a preview, as a text piece is. A slow reader can lose
  one. A lost end closes at the next model call.
- A page that opens in the middle of a turn has no stream, so it shows no
  tool call of that turn.
- The status script is one copy in lg and one in zerg. Change both
  together.
