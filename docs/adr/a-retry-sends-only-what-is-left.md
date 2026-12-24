# ADR: A retry sends only what is left

## Status

Accepted, 2026-12-24. It closes the open question of the tour report in
issue #586: is "once" true for the first half of a long message?

## Context

Discord takes 2,000 characters in one message, and lg sends 2,500 at most
on Slack. A longer text goes out in parts. When a part failed, for example
on a second rate limit, the parts before it stayed in the chat and the
whole text counted as not sent. Each sender with a retry then sent the
whole text again:

- the news of a heartbeat and the brief, up to 3 tries of the engine,
- the reply to a chat message, when the message comes again,
- the kept answer of an approval, up to 16 tries.

So the owner read the first part two times or more. The README says that a
reply and the news go out once.

## Decision

- **A key for each text.** `Chats::send_once` takes a key: the report key,
  the message that the reply answers, or the approval. It sends one message
  at a time, and keeps the unsent rest under the key after each one. The
  next call with the key sends the rest.
- **The rest wins over the new text.** The brief adds counts to its text at
  each try, so a second text can differ. The parts that went out belong to
  the first text, and so does its rest.
- **The relay too.** lg cuts the text before it calls zerg, at the limits
  that zerg uses. zerg then has nothing to split, so lg knows which part
  failed. This needs no change in zerg.
- **In memory, 64 texts at most.** The oldest rest goes first.

## Consequences

- A restart between two tries sends the whole text again. That is the old
  behavior. The tries of the engine are seconds apart.
- A part whose answer was lost on the way back goes out again, because lg
  cannot know that the service took it.
- An approval notice has no key. It always fits in one message.

## Alternatives

- **The rest in `memory.db`.** It survives a restart, but it writes the
  text of each long message to one more table for a short window.
- **More tries of one part in place.** It holds the job loop for longer,
  and a longer outage still repeats the first part.
