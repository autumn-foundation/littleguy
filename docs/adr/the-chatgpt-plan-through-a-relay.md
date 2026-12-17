# ADR: The ChatGPT plan through a relay

## Status

Accepted, 2026-12-17. Mark: "we have chatgpt subscription login on
littleguy now. How do we make this work on zerg? Do I have to log in per
littleguy? Or can we make a san mateo login that then gets fed to
littleguys?" It extends the standalone preview of
`docs/proposals/chatgpt-plan.md`, which left zerg out. zerg holds the grant
(zerg ADR `a-chatgpt-plan-sealed-in-san-mateo`).

## Context

`lg chatgpt-login` keeps the plan grant of the owner in
`~/.config/littleguy/chatgpt-plan/session.json`, and `lg` refreshes it on
that host. On a fleet that fails three ways:

- A refresh rotates the refresh token. Two hosts with one copy of the grant
  break each other at the first refresh.
- A root shell on a Sprite reads the file, and the grant is the account of
  the owner.
- The sign-in callback binds to `127.0.0.1`, so each Sprite needs a browser
  of its own, and each sign-in registers a new client.

`lg` already calls OpenAI and OpenRouter through `LG_BASE_URL`, and zerg
already relays model calls with the MCP token of the agent in place of the
key.

## Decision

1. **A relay grant.** `chatgpt_plan::Grant` is `Local(Session)` or
   `Relay { base, token }`. `PlanModel` and `lg chatgpt-models` take a
   grant. A local grant calls `https://api.openai.com/v1` with the access
   token of the session. A relay grant calls `<base>/responses` and
   `<base>/models` with the token of the relay, and never refreshes.
2. **Picked by `--base-url`.** `--model chatgpt-plan` with `--base-url` (or
   `LG_BASE_URL`) reads the relay token from `LG_CHATGPT_PLAN_TOKEN`, a
   house key like any model key: `lg keys import` seals it. Without a
   token, `lg serve` fails at start and names the variable. An API key
   never stands in: the plan still never falls back to a paid model. Without `--base-url`, `lg` uses the local
   session as before. `lg chatgpt-models` asks the relay when both
   variables are set.
3. **A hand-off.** `lg chatgpt-export` prints the grant as one line of JSON,
   then removes `session.json`. Only one holder may refresh a grant, so the
   grant leaves the host. The line holds `kind`
   (`littleguy.chatgpt-plan.grant`), `version` (1), `client_id`, `subject`,
   `access_token`, `refresh_token`, `scopes` and `expires_at`. The host ID
   stays, so a later sign-in on the host keeps its client. When stdout
   fails, the session stays. Without the plan scope, nothing is printed.
4. **The sandbox.** `LG_CHATGPT_PLAN_TOKEN` joins `SECRET_NAMES`, so code in
   the box never reads it.

## Options

| Option | Result |
|---|---|
| Copy `session.json` to each host | Rejected. The first refresh breaks the other copies. |
| Sign in on each Sprite | Rejected. A browser per Sprite, a client per host, and root reads the grant. |
| Keep the grant here and send it to zerg on each refresh | Rejected. Two holders still race, and the Sprite still holds the grant. |
| A relay grant and a one-time hand-off (chosen) | One holder refreshes. A Sprite holds only the MCP token of its agent. |

## Consequences

- An owner signs in once on any host, runs `lg chatgpt-export`, and pastes
  the line in zerg. Every agent of that owner can use the plan.
- After a hand-off, the host of the sign-in has no grant. To use the plan
  there without zerg, the owner signs in again, which makes a second grant.
- The line of `lg chatgpt-export` is a credential. It goes to the terminal
  of the owner, never to a log.
- The format of the line is a contract with zerg. A change bumps `version`.
