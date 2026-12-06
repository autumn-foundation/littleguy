# ADR 0065: The assistant reads the time

## Status

Accepted, 2026-12-06. Milestone M5.20. Mark asked whether zerg can put
the current date and time into the system prompt of each turn.

## Context

A model has no clock. The system prompt of the assistant is the fixed
`system` string of the config. The memory block is read again on each op,
but it holds notes, not the time. So the assistant guessed the date from
its training, or from a date in the conversation. It could not say how
long ago a message came, or whether a goal is due today.

zerg cannot add the time. It writes the config of an agent, which is
fixed between reloads. Messages from Discord, Slack, camel and the
heartbeat never pass through zerg. So `lg` adds the time itself.

The system prompt is the wrong place for it. It is the head of the prompt
cache of each provider. A line there that changes on each turn makes
each call pay for the whole conversation again.

## Decision

- **A clock line at the head of each message.** The daemon writes
  `[littleguy clock] Saturday 2026-12-05 21:42 EST, UTC-05:00
  (America/New_York)` on the first line of each message that it sends to
  the assistant: the chat, the web pages, the owner hook, Discord, Slack
  and camel. The rest of the message follows on the next line.
- **The same line on each wake.** A heartbeat, a brief, a reflection and
  a booked wake get the line after their mark line, so `wake::is_tick`
  still knows them. The line gives the time of the wake. That time is in
  the key of the arm already, so a wake still has one key.
- **The time zone of the owner.** The line uses `[memory] timezone`, the
  zone that the brief and the heartbeat already fall back to. A zone that
  the bundled tzdb does not know reads as UTC, with a warning.
- **The `now` tool.** It answers the local time and the UTC instant. It
  only reads. A long run calls it for a fresh reading. The engine records
  its result, so a replay reads the same time.
- **The owner reads only the words.** The history, the past
  conversations, the answer lookup and the reviewer drop the clock line
  at the head of a message. The offline model echoes the words without
  it. `littleguy-core::clock` holds the mark, so both crates read it.
- **A config switch, `clock`, on by default.** Mark: the time is one of
  the first things that a model gets wrong without it. An agent that lives
  in another time turns it off with `clock = false`, such as a guard of a
  castle in 1607 in agent_mud. Then no message and no wake has the line,
  and the `now` tool is not offered. So the agent reads only the date of
  its prompt. The key is new, so zerg renders its config form from the
  new schema.
- **A cargo feature, `clock`, on by default** (ADR 0026). A build without
  it sends no line, has no `now` tool and refuses `clock = true`. It still
  drops a line from an older transcript.

## Consequences

- The transcript keeps the time of each message. So the assistant can
  say how long ago something was said, and a consolidation pass reads the
  time of each episode from its text.
- The prompt cache stays warm. Each line is written once and never
  changes.
- Each message costs about 25 more tokens.
- A camel message reads the time at which the route maps it. A message
  that the route maps again after a crash keeps its first payload, since
  its id is the idempotency key.
- A person can still type a line that starts with the mark. Only the
  first line of a message is dropped, and the daemon always writes that
  line, so the words of the person stay whole.
