# ADR: The owner finds a past conversation

## Status

Proposed, 2026-12-11, by the Nova persona run. It waits for Mark.

## Context

The History page (ADR 0039) lists the past conversations of the web and
the CLI, newest first, by their first line. `recall` (ADR 0061) finds a
fact or an episode of the memory by meaning. Neither answers "when did I
ask about the dentist?". The memory keeps what the assistant chose to
keep, and a conversation is listed only by how it began. So an owner who
remembers a word, and not the day, opens each conversation in turn.

The runtime database already holds each turn of the owner, as the op
signal of its run, until the purge of the run. The history reads it with
no store of its own. A find can read the same rows.

## Decision

- **One read.** A new owner read, `Request::FindPast { words }`, answers
  with the turns of the owner that hold the phrase, newest first, at most
  50, and whether older turns hold it too. It changes nothing. It answers
  beside the loop (ADR 0038), as each read does.
- **The owner's words only.** A find looks at the turns that the web and
  the CLI sent, the same turns that the History page counts. It never
  looks at the clock line before a turn (ADR 0065), at an answer of the
  assistant, or at a tool result. An answer lives in a state snapshot,
  which is much larger than a turn. That is a later step.
- **A plain phrase.** Each run of white space counts as one space, in the
  words and in the turn. So a phrase finds a line that the turn broke in
  two. ASCII letters match in either case, and every other code point
  matches only itself. No pattern, no stemming, no index.
- **SQLite sifts, Rust decides.** The store sifts the turns by the
  longest word of the phrase with `instr(lower(text), lower(word))`, and
  the daemon decides each row that is left. SQLite `lower` folds the same
  ASCII letters, so the sift never drops a row that the phrase holds. A
  row that the daemon refuses costs one call, and the read stops at the
  cap.
- **A proved snippet.** Each hit shows at most 160 code points around the
  first hit, as near the middle as the text allows. `littleguy-core::find`
  holds `window`, and `formal/verus/src/find.rs` proves that the snippet
  holds the whole hit, stays inside the text, is never longer than the
  width or the hit alone, and gets the full width when the text is longer.
- **Two surfaces.** `lg history --find WORDS` prints one line for each
  hit, with the id of its conversation for `lg history <id>`, and the hit
  in brackets. The History page gets a find box. A find is a plain GET
  form, `/history?find=words`, so it has its own URL, and each hit links
  to its conversation, or to the chat when it goes on now. It is a maud
  page on autumn-web, on loopback only, as each page.
- **A cargo feature.** `history-find`, on by default, needs `history`
  (ADR 0026). A build without it answers the read with `off`, and the
  History page shows no box.

## Consequences

- The owner finds an old conversation by a word in it, with no model
  call.
- A find walks the ops newest first and stops once it knows the
  answer: at the clear before the hit after the cap. So a phrase of many
  turns reads only the newest stretch of the history. A rare phrase still
  reads each op, with no sort and no numbering of the ops. At 3,200 turns
  a find of a phrase of every turn takes 4,686 VM steps, not 652,411, and
  a phrase of no turn 176,230, not 457,792 (`docs/sql-profiles/history-find`).
  An index is a later step, if a large history needs one.
- A turn of Slack or Discord shares the transcript but is no turn of the
  history, so a find does not see it.
- A later step can find in the answers of the assistant, and jump to the
  hit inside the conversation.
