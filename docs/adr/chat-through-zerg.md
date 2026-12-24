# ADR: Chat through zerg

## Status

Accepted, 2026-12-06. Mark asked how to set up Slack and Discord for the
littleguys on zerg, and approved "chat runs in zerg". This ADR is the
littleguy side. zerg ADR `chat-in-zerg` is the other side.

## Context

lg talks on Discord over the gateway websocket, and on Slack over Socket
Mode or the Events API (ADR 0016). Each mode assumes a host that stays up
and holds its own bot:

- A Sprite pauses about 30 s after its last inbound request, and each
  pause drops every TCP connection (ADR 0051). The Discord gateway and the
  Slack socket go deaf until the next wake.
- The Events API needs a public URL. zerg keeps each Sprite URL private.
  Sprites 2 can make a service public, but that public URL skips zerg.
- Each agent needs its own Slack app and its own Discord bot, and its
  tokens live on its Sprite.

zerg is always on, and already reaches each Sprite through the owner hook,
which wakes it. zerg also already proxies the provider calls of an agent
(ADR 0062).

## Decision

1. **A relay mode, `[chat_relay]`.** It takes `url`, the base of the chat
   relay of zerg, and `bearer_env`, the variable of its bearer token. The
   URL is https, or http on a loopback host for tests. The section needs
   `[hooks]` with `owner_token_env`, because the relay calls the hooks.
   Feature `chat-relay`, on by default.
2. **The relay is one more way out for Discord and Slack.** With
   `[chat_relay]`, both chat channels run. `Chats` sends each reply, each
   notice with buttons and each brief through the relay:
   `POST <url>/send` with `service`, `channel`, `text` and `buttons`, and
   `POST <url>/dm` with `service` and `user`, which answers `channel`.
   zerg splits and escapes each text for its service. lg sends a long text
   that it may try again one message at a time, at the same limits (ADR
   `a-retry-sends-only-what-is-left`).
3. **The relay is one more way in.** zerg calls two hooks with the owner
   hook token. Each hook checks the token before it reads the body. The
   two hooks are:
   - `POST /hooks/relay/message` takes `owner`, `service` and `message`
     (`id`, `channel_id`, `author_id`, `content`). It runs the message as
     a Discord or Slack message runs today, and answers once the reply
     went out. The request holds the Sprite awake while the model works.
     A run or a send that failed answers 503, so zerg tries again. A
     message that comes while a request waits for a decision answers 409.
     lg keeps nothing in memory, so a restart loses nothing: zerg keeps
     the message. When the wait ends, lg calls `POST <url>/release` once,
     and zerg brings the held messages again.
   - `POST /hooks/relay/press` takes `owner`, `service`, `user_id`,
     `custom_id` and `channel_id`. It answers `{"update": text}`,
     `{"private": text}` or `{}`, and zerg shows it. It answers after an
     approved run resumed and sent its replies, so the request holds the
     Sprite awake for that work too. A reply that did not go out stays in
     the stores, and a later tick sends it. The hook answer gives the next
     try as the next wake (ADR `a-lost-answer-goes-out-again`).
4. **Every check stays in lg.** The sender is `slack:<user>` or
   `discord:<user>`, as before. Pairing, `allowed`, the approver and the
   message id as the op key all work as they do for a native bot. zerg
   only says which agent a message goes to. A stranger in a routed channel
   gets the pairing answer, as in a DM today.
5. **One mode at a time.** `[chat_relay]` with a native token
   (`DISCORD_BOT_TOKEN`, `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN` or
   `SLACK_SIGNING_SECRET`) fails `lg serve` at start. lg cannot tell
   which bot the owner wants.
6. **No catch-up read.** A native channel reads the history it missed
   after a connect. In relay mode zerg holds each message until a hook
   answers it, and the message id makes a retry run nothing new. A retry
   of a run whose reply did not go out sends the last answer again. zerg
   brings the messages of one agent in order, one at a time. So the
   delivery cursor of a sender never passes a message whose reply did
   not go out.
7. **`[chat_relay]` waits for a restart.** The relay client and its hooks
   start with `lg serve`, so a reload keeps the running section. Its
   `bearer_env` is a house key, so a patch never carries the token.

```mermaid
sequenceDiagram
  participant U as Slack or Discord
  participant Z as zerg
  participant L as lg on a Sprite
  U->>Z: message or mention
  Z->>L: POST /hooks/relay/message (wakes it)
  L->>L: routing, pairing, run
  L->>Z: POST /chat/v1/send (reply)
  Z->>U: post in the channel
  L-->>Z: 200 once the reply went out
```

## Consequences

- One Slack app and one Discord bot serve every agent of a zerg.
- A Sprite holds no chat token.
- A relay send fails when zerg is down, as a native send fails when
  Slack is down. The log says so, and the next message tries again.
- zerg must write `[chat_relay]` only when the lg on the Sprite knows the
  section. An older lg refuses the unknown key.
