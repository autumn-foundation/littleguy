# ADR: A call waits for a connect

## Status

Accepted, 2026-12-17. Roadmap entry
[a-call-waits-for-a-connect](../roadmap/a-call-waits-for-a-connect.md).
It amends one decision of
[ADR 0031](0031-api-calls-through-san-mateo.md): "With no connection,
the tool says `lg connect <integration>`". Its other decisions stay.

## Context

`api_get`, `api_send` and the Google tools find the newest connection of
the owner at each call (ADR 0031). With none, the call fails, and the
model reads "The owner runs `lg connect <integration>`". The model then
tells the owner, the owner connects, and the owner asks again. The work
of the first ask is lost.

autumn-harvest-agent 0.12 adds durable connect waits (engine issue
#2954). A tool returns `AgentError::authorization_required` with the
integration it needs. The loop parks the call on a durable signal. The
answer `Connected` runs the same call again, with the same idempotency
key. Any other end refuses the call, and the model reads why. The engine
proves the kernel in Verus: a call runs at most four times, only
`Connected` runs it again, and a run that cannot wait never parks. A
heartbeat tick, a follow-up and a probe cannot wait.

San Mateo 0.3 brings the same wait to apps that serve many end users,
in `san-mateo-harvest`. Its `GrantTool` needs a grant for each end user,
and its `answer_connected` reads a Postgres runtime. lg has one owner, a
SQLite runtime and its own tools, so it uses the engine wait directly.

## Decision

- **A tool asks.** With no connection of the owner, `api_get`,
  `api_send` and the Google tools return `authorization_required` for
  the integration. The reason names `lg connect <integration>`, so a run
  that cannot wait still tells the model what to do. A store that does
  not read is still a plain tool error.
- **No secret in the history.** The request holds the integration and
  the reason only. A connect link holds a session token, so the request
  never holds one. The daemon makes a fresh link when it tells the
  owner.
- **A connect wait is a request.** The daemon claims a connect wait as
  it claims an approval: one record, one number, one notice. So the
  rules of a wait hold: a chat message waits until the request ends,
  `lg approvals` lists it, `lg deny` ends it, and the requester gets the
  answer. The record names the tool, the integration and the reason.
  The reviewer of `approve = "auto"` never decides one: only the owner
  can connect an account.
- **The notice carries a link.** The approver gets the reason, a fresh
  connect link and two buttons: "Connected" and "Skip". With no chat,
  the log names `lg connect` and `lg deny`.
- **The daemon sees the connect.** Each tick checks the integration of
  an open connect request. When the owner has a connection, the daemon
  answers `Connected` and drives the run on. `lg serve` ticks each
  second, so the call goes on a second after the connect. "Connected"
  and `lg approve` answer `Connected` at once. A false answer costs one more
  ask, never a call without a credential, because the tool checks again.
- **Each answer names the connect.** `Waiting`, `Busy` and each listed
  request carry the integration that the call needs. So `lg chat`, the web
  chat and an editor name `lg connect`, and none of them offers `lg
  approve` as the way on (issue #501).
- **"Skip" and `lg deny` decline.** The model reads the reason.
- **The wait has the approval timeout.** `[approvals] timeout_secs`
  bounds a connect wait too. At the end, the model reads that the owner
  did not connect.
- **A daemon whose tools can ask keeps the store.** A local San Mateo
  with `[api]` or `[google]` keeps the request store, even when no flow
  rule asks.

## Options

| Option | Result |
|---|---|
| Keep the plain error | Rejected. The owner asks twice, and the first work is lost. |
| `san_mateo_harvest::agent::GrantTool` | Rejected. It needs a grant for each end user and a Postgres runtime for its answer. lg keeps its own tools. |
| A connect page on the loopback web, with its URL in the request | Rejected for now. It needs `[web]`. A fresh link in the notice works with every setup. |
| A San Mateo `auth` webhook to the daemon | Rejected. A check of the store at each tick is simpler, and it works with `lg connect` as well as the notice link. |

## Consequences

- The owner connects once, and the call that asked goes on.
- While a connect request waits, the assistant holds new chat messages,
  as it does for an approval.
- The remote mode (ADR 0062) keeps one connection for each integration,
  so no tool asks there. zerg decides a missing connection itself.
- The camel `san-mateo:` steps keep the plain error: a step is not a
  tool call, and it cannot park.
