# ADR: A named message is a turn

## Status

Accepted, 2026-12-16. It amends ADR 0039. It fixes issue #286.

## Context

The history counts a user message as a turn when its op key starts with
`cli-` (ADR 0039). The list, the find
([ADR](the-owner-finds-a-past-conversation.md)) and the view of a
conversation use this rule.

A fresh id of the web and the CLI starts with `cli-`. But `lg chat
--message-id task-7` and `lg run --message-id task-7` sent `task-7` as
the key. So the history did not show the message.

The op payload of the engine has no field for the source of a message.
So the key is the only mark of the source.

## Decision

- **The client adds a prefix.** `lg chat` and `lg run` send the key
  `cli-id-<id>` for `--message-id <id>` (`client::message_key`). The
  daemon and the history do not change.
- **No collision.** A digit follows `cli-` in a fresh id, and `acp-`
  follows it in an editor id. So a named key never equals those keys.
  Two different ids never share a key. The property test
  `named_keys_are_their_own` in `client.rs` checks this.
- **A limit.** An op key takes at most 128 bytes (`ids::MAX_ID_BYTES`),
  and `cli-id-` takes 7. So `--message-id` takes at most 121 bytes.
  `lg chat` and `lg run` refuse a longer id before the op starts.
- **The trajectory keeps the name.** `lg run` names the session of its
  trajectory with the id that the owner gave, not with the key.

## Alternatives

- **The daemon adds the prefix to each socket chat.** The web, the editor
  and the owner hook already send `cli-` keys. A second prefix changes
  their keys, so a retry runs again. The live stream also watches the id
  that the client sent, so the stream breaks.
- **The history counts each key except those of Slack and Discord.**
  Then each new source shows in the history until a rule removes it.
- **The op payload names the source.** This needs a change in the engine.
- **The prefix `cli-` alone.** The id `acp-x-1` then gives `cli-acp-x-1`,
  which can equal the key of an editor message. The engine then drops one
  of the two as a duplicate.

## Consequences

- After the upgrade, a retry with the id of a message that an earlier
  version sent runs the message again, because the key changed. This also
  holds for a second `lg run` with the same id on the same `--db`.
- A message that an earlier version sent with `--message-id` stays out of
  the history.
- `lg chat` refuses a bad id before it connects, with exit status 2. Before,
  the daemon refused it, with exit status 1. An id of 122 to 128 bytes
  worked before and is now refused.
- The owner hook sends the key that its caller gives. A caller that wants
  the history to show its messages uses a key that starts with `cli-`.
  That key must not start with `cli-id-` or `cli-acp-`, or have a digit
  after `cli-`. Those keys belong to the CLI, the web and the editor.
