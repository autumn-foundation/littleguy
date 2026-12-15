# ADR: News outlives the window

## Status

Accepted, 2026-12-15. It extends
[ADR 0052](0052-an-unread-marker-for-news.md). Issue 160 found the gap.

## Context

ADR 0052 counts news turns in the window of the conversation. The engine
drops turns from the front of the window. Other traffic can push news
out before the owner looks: chat on Slack or Discord, or the tool rounds
of later ticks. Then the news is gone from every page. The count falls,
and a reload does not show it. The History page lists only conversations
with a person turn. The README says that the news "waits in the web
chat", and the owner reads that as "until I look".

The engine owns the trim. littleguy cannot keep a turn in the window.

## Decision

- **A copy outside the window.** The table `kept_news` (schema 30) holds
  each news turn that the owner did not see. A row holds the text and an
  anchor.
- **The anchor is a mark on the spine.** The spine holds a print of each
  text message in the window, tick prompts too. A tick prompt has a
  clock line, so two news turns with the same text get different
  anchors. The anchor of a row is the mark of the spine up to and
  including its turn.
- **The proved kernel finds the row.** `resume_at` resolves each anchor,
  as it resolves the seen mark. No new kernel is necessary. A point above
  0 means that the turn is in the window. A point of 0 means that the
  turn left.
- **Two rows never share a turn.** The rows resolve newest first. Each
  older row must resolve before the point of the newer row. Row ids
  follow the order of the thread, so this order is the thread order.
- **Only the loop adds rows.** The loop keeps rows after each op, after a
  tick, after a decision, and before a new conversation. It keeps each
  news turn after the seen mark that no row holds. It drops each row
  that the mark covers. A page can read an older thread than the loop.
  If a page added rows, an anchor could name a later point than that
  thread. Then the page would add a second row for the same turn.
- **A mark only drops rows.** `MarkSeen` gets `shown`: the newest row
  that the page read. The mark drops each row up to `shown`, and each row
  that the new mark covers. Both happen in one write with the mark.
- **One read gives the chat.** `Request::Thread` gives the turns, the
  rows that left, and the newest row id. It reads the rows before the
  thread. The thread is then at least as new as each anchor. So a row in
  the window never looks as if it left.
- **The count adds what left.** `unread` is the news in the window after
  the mark, plus the rows that left.
- **The chat shows what left at the end.** The chat page shows each row
  that left at the end of the thread, with the label "littleguy, on its
  own, earlier". The end is where the owner looks. The poll appends each
  row that left once, before the news in the window. The poller carries
  `kept`, the newest row that the page read.
- **The store keeps 500 rows.** Older rows go, as in the tick log.

## Consequences

- A window drop does not change the count. A stateful property test
  checks this for each mix of news, talk, drops, looks and new
  conversations (`unread::kept::tests`).
- After a new conversation, each row is out of the window. So news that
  the owner did not see stays on the chat.
- After the owner looks, a row goes. The turn is then like any other turn
  that left the window.
- A page render marks its rows as seen, as a page render marks the
  window as seen in ADR 0052. A second tab then does not show them.
- A tick that ends while a page loads can show its news two times in
  that tab: one time in the window and one time as earlier news. A page
  from before this change sends no `kept`, so its poll can also append a
  row two times. A reload shows each row once.
- The seen mark of ADR 0052 resolves on turns without tick prompts. When
  the window holds only news with the same text, a mark can match a
  later point after a window drop, and hide new news. This is the limit
  of ADR 0052, and this change does not make it worse.
- The schema goes to 30. An older build refuses the file.
- `holds` compares the rows of `kept_news` too. A row after an import
  makes it false, so the daemon keeps the old file and warns.
