# ADR: A correction given three times

## Status

Accepted, 2026-12-25. Mark asked for a coach for chat messages. zerg checks
a draft with no model (zerg ADR `a-chat-coach`). This is the request behind
its second part, **Find repeats**.

## Context

An owner who says "too long" for the third time writes a rule that the
standing text lacks. The messages of the owner are on this agent, so the
search runs here and zerg never gets them.

A model can find that three messages say one thing in other words. It can
also make up a pattern, or write a rule that nobody asked for. So it gets
the same treatment as the other requests of the coach (ADR
`the-coach-checks-its-quotes`): it quotes, and code checks.

## Decision

- **One owner request, `coach_repeats`.** It gets the standing text as it
  stands in the form. One call to the model of the refine loop reads the
  text and the messages. It answers beside the loop and saves nothing.
- **What it reads.** The last 150 messages of the owner that the engine
  still keeps, 400 characters of each. They come from the web, the CLI and
  zerg, by the start of their message id. A message of a colleague comes
  through the same door, so its frame keeps it out (ADR
  `a-colleague-is-not-the-owner`). A message from a chat service, a camel
  route or an editor stays out.
- **Three messages, quoted.** A repeat counts only with at least three
  different messages, and each one must hold its quote. A quote has three
  words or more, or it is the whole message.
- **One short line, with nothing new.** The line has 240 characters at
  most. It brings no number, link or name that the cited messages lack, and
  no strict word when no quote has one. A line that the standing text holds
  is dropped.
- **What the owner set aside stays away.** The request carries each repeat
  that the owner set aside: when its messages arrived, and when the owner
  set it aside. A repeat that shares a message with one of them comes back
  only when it cites a newer message.
- **At most three repeats**, and none is a normal answer. Fewer than three
  messages cost no call.

## Options

- **Compare the messages by their embeddings.** It finds messages on one
  topic, not one correction in other words, and it writes no line.
- **Let the reflection write the rule on its own.** The memory does that
  for facts. The standing text belongs to the owner, so a line goes in only
  when the owner takes it.
- **Send the messages to zerg.** Then they sit in a second place for no
  gain.

## Consequences

- The check does not prove that the messages mean the same. The owner sees
  the quotes beside the line.
- Another wording of a correction that is in the standing text can still
  come up. The model is told to leave it out, and the owner can set it
  aside.
- A purge of old runs takes their messages. An agent that keeps few days
  finds few repeats.
- One call reads up to 60,000 characters, about 15,000 tokens.
- The feature `coach` now needs `history-find`, whose read it uses.
