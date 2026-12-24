# ADR 0062: A remote San Mateo

## Status

Accepted, 2026-12-06. Milestone M5.17. Asked for by zerg ([zerg ADR
0018](https://github.com/wheelhorsedev/zerg/blob/main/docs/adr/0018-integrations-in-zerg.md)).
Mark: "we have the callback in zerg, and then that gets fed into the
littleguys".

Amended 2026-12-23: San Mateo parses the table ([ADR
the-shared-san-mateo-table](the-shared-san-mateo-table.md)). A tool call goes
through a San Mateo grant, and `token_env` names its token ([ADR
calls-through-a-grant](calls-through-a-grant.md)).

## Context

`lg serve` embeds San Mateo (ADR 0004). The connect pages and the OAuth
callback listen on a loopback address. On a Sprite of a zerg fleet, no
browser runs on that host. Each agent would also need its own connect,
and the sealing key would reach every Sprite.

zerg now keeps the connections of each owner. It serves the San Mateo
proxy to its agents at `<zerg>/sm/<integration>/proxy/<path>`, with the
MCP token of the agent as the bearer. A grant of a role decides what an
agent reaches.

## Decision

- `[san_mateo] remote = { url, bearer_env }` turns on the remote mode.
  The URL is a plain `https` URL. `bearer_env` names the variable of the
  token.
- In that mode each `[[san_mateo.integration]]` has only `key` and
  `provider`. A `bind`, a `catalog`, a `client_id` or a
  `client_secret_env` fails the config, since the remote keeps them.
- lg runs San Mateo in memory, with no pages, no refresh loop and no
  sealing key from the environment. Each integration gets an API key
  provider of its own, `lg-remote-<key>`. Its base URL is
  `<url>/<key>/proxy`, and it sends the key as `Authorization: Bearer`.
  One connection of the owner holds the token.
- So the Google tools, `api_get`, `api_send` and the `san-mateo:` steps
  work with no change. Each one finds the newest connection of the owner
  and calls the proxy of San Mateo, which now sends the call to the
  remote. The path rules of San Mateo still hold: the call goes to the
  host of the remote, and a call cannot change it.
- `lg connect` and a disconnect answer that the remote keeps the
  connections. The listing shows one connection for each integration.
- The gates of lg stay. `api_send` and a write step wait for the owner,
  and an unattended run stays read-only. The remote checks its own grants
  too.

## Options

| Option | Result |
|---|---|
| A second proxy client beside San Mateo, in each tool | Rejected. The Google tools, the API tools and the camel component each need a new path, and the camel component takes a `SanMateo`. |
| San Mateo in memory, with a provider that points at the remote | Accepted. Every caller keeps its code. |
| Tokens pushed from zerg to each Sprite | Rejected in zerg ADR 0018. |

## Consequences

- The token of the remote lives in memory only, in a store that ends with
  the process.
- The API tools show the base URL of the real provider, from the built-in
  catalog, so the model writes the same paths.
- A call takes one more hop. A refused call comes back as the status of
  the remote, such as 403 for a write with a read grant.
