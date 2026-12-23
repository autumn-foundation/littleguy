# ADR: An answer goes to its asker

## Status

Proposed, 2026-12-23, by the Warden persona run. It waits for Mark.

## Context

All persons share one conversation with the assistant. The agent state
holds `last_answer`: the answer of the newest op. Three paths sent it to a
person without a check that the newest op was the op of that person:

- **A message that comes again.** A reply that does not go out moves no
  cursor, so the next connect reads the message again (ADR 0002). Its op
  is a duplicate, and the daemon answered with `last_answer`. By then the
  owner can have written, so a colleague got the answer to the owner. A
  colleague can cause this: Discord refuses a direct message to a user who
  blocked the bot.
- **A request that ends.** After a decision, a brief or a heartbeat that
  is due runs in the same drive as the op of the requester. Its text then
  went to the requester.
- **A second wait.** An op can wait two times. After the first decision
  the op has no answer yet, so the requester got an older answer.

An op of a message has a check for the second case already. The end of a
request did not have it.

The end of a request also did not look at the access of the requester. A
person whom the owner unpaired still got the answer.

## Decision

- **`last_answer` goes to a person only when their op is the newest op.**
  The daemon notes the run count while a request waits, as an op of a
  message does before it is sent. `daemon/whose.rs` holds the check for
  each path.
- **Else the transcript gives the answer.** A request finds its turn by the
  id of its call. A turn of a tick never counts. A message that comes again
  finds its turn by its words. When two turns have the same words, nobody
  can tell who wrote which one, so there is no answer.
- **While the same run waits again, nothing goes out.** The op ends its run
  (ADR 0035), so the op goes on. The answer comes at its end.
- **An answer needs access at the time of the send.** The daemon looks up
  whose chat it is. When that sender is not allowed any more, the request
  closes and a kept answer goes. This covers `lg unpair`, a change of
  `allowed` at a reload, and one at a restart. The approver keeps its
  answers.
- **`lg unpair` keeps the entry in `pairings.json`, with `paired` false.**
  The entry says whose chat a channel is.

## Consequences

- A message that comes again with words that the conversation holds twice
  gets `(no answer yet)`, and the sender asks again.
- The words are not an exact key. When the turn of a message left the
  conversation, and another person later wrote exactly the same words, the
  message that comes again still gets that answer.
- After a restart, or when another op ran in the same drive, an answer of a
  request does not say that its op stopped early.
- A sender whose chat the store does not know yet still gets the answer.
  The store learns the chat from the first reply that goes out.
- `pairings.json` keeps the id of a person after an unpair.

## Alternatives

- **Keep the message id with each answer.** It is exact, also for words
  that come twice. It needs a new table, and the engine keeps the
  transcript with no id. A later change can add it.
- **Store the sender with each request.** It changes the text of a stored
  column, and an old row has no sender.
