# ADR: A named message is a turn

## Status

Accepted, 2026-12-16. It fixes issue #286.

## Context

The history counts a user message as a turn when its op key starts with
`cli-` (ADR 0039). The list, the find
([ADR](the-owner-finds-a-past-conversation.md)) and the view of a
conversation use this rule.

A fresh id of the web and the CLI starts with `cli-`. But `lg chat
--message-id task-7` and `lg run --message-id task-7` sent `task-7` as
the key. So the history did not show the message. The owner sent it, and
the views did not show it.

The op payload of the engine has no field for the source of a message.
So the key is the only mark of the source.

## Decision

- **The client adds a prefix.** `lg chat` and `lg run` send the key
  `cli-id-<id>` for `--message-id <id>` (`client::message_key`). The
  daemon and the history do not change.
- **No collision.** A digit follows `cli-` in a fresh id, and `acp-`
  follows it in an editor id. So a named key never equals those keys, and
  two different ids never share a key. A property test checks this.
- **A limit.** A key takes at most 128 bytes. So `--message-id` takes at
  most 121 bytes. The client refuses a longer id before it sends.
- **The trajectory keeps the name.** `lg run` names the session of its
  trajectory with the id that the owner gave, not with the key.

## Alternatives

- **The daemon adds the prefix to each socket chat.** The live stream
  watches the id that the client sent, so the stream breaks. The id is
  also no longer the key of the op.
- **The history counts each key without a chat prefix.** Each new source
  then shows in the history until a rule removes it.
- **The source in the op payload.** This needs a change of the engine.
- **The prefix `cli-` alone.** The id `acp-x-1` then gives the key of an
  editor message, and the engine drops one of the two as a duplicate.

## Consequences

- A retry across the upgrade with the same id runs the message again,
  because the key changed.
- A message that an earlier version sent with `--message-id` stays out of
  the history.
- The owner hook sends the key that its caller gives. A caller that wants
  the history to show its messages uses a key that starts with `cli-`.
