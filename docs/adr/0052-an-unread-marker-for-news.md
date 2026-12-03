# ADR 0052: An unread marker for news

## Status

Accepted, 2026-12-03.

## Context

With `[heartbeat] deliver = "web"`, a tick with news adds a turn to the
conversation. The chat shows it as "littleguy, on its own". Nothing told
the owner that it came. The tab title, the nav and the page looked the
same until the owner scrolled to the end.

A turn has no time. The transcript keeps no time for each message. The
window drops old messages from the front, and a new conversation clears
all of them. So an index alone does not find the last turn that the
owner saw.

## Decision

- **A seen mark, not a time.** The mark is the count of turns that the
  page showed, and the print of the last one. A print is the FNV-1a hash
  of the speaker and the text.
- **A proved kernel finds the point.** `littleguy_core::unread::resume_at`
  takes the last turn with the seen print, at or before the seen count.
  The window drops turns only from the front, so the seen turn can only
  move to an earlier index. When no turn has the print, every turn that
  stays came after the mark. `count_from` counts the news turns after the
  point. `formal/verus/src/unread.rs` proves both.
- **The stores keep one mark.** The table `seen_marks` holds one row
  (schema 12). A new mark replaces the old one. The mark lives across a
  restart and moves with the tenant database.
- **Two requests.** `unread` answers the count of `Speaker::Unprompted`
  turns after the mark. `mark_seen` keeps a mark. Only the owner may send
  them.
- **Both answer beside the loop** (ADR 0038). The mark is page
  bookkeeping in one row that no run owns. So a page never waits for a
  run to show the badge. Before the stores open, the loop answers.
- **The page marks what it showed.** The chat sends the mark of the turns
  that it rendered, not "now". A tick that ends between the read and the
  mark stays unread.
- **The badge and the title.** Each page shows a badge on **Chat** with the
  count, and the title gets a `(n)` prefix. A page that is not the chat
  polls the badge every 60 seconds.
- **The chat polls with htmx.** While the chat is open, it polls
  `/chat/news` every 60 seconds with its own mark. The answer appends each
  new turn that the assistant sent on its own, and gives the poller the
  new mark. So each tab appends each turn once. The poll skips other
  turns: the page shows the owner's turns already, and a Slack or Discord
  turn is no news.
- **A hidden tab keeps the news unread.** The poll marks the owner's mark
  only while the tab is visible. When the tab shows again, the chat polls
  at once.
- **An optional notification.** A button asks for the permission. With
  it, a poll that appends news to a hidden tab shows a notification. The
  notification holds a count, not the text.

## Consequences

- No engine change. The SSE route of the chat stays for answers only. A
  push of news can replace the poll when the engine reports the end of a
  tick.
- A news turn that came before an owner turn, after the page loaded,
  shows at the end of the thread until the page loads again.
- Two turns with the same speaker and text look the same to the kernel.
  It takes the last one at or before the seen count. A copy after the
  seen count never hides news. After a window drop, a copy that moves to
  the seen count can hide the turns between the two copies.
- Before the first mark, each news turn in the conversation counts.
