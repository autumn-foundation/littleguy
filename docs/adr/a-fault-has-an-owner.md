# ADR: A fault has an owner

## Status

Accepted, 2026-12-31. It is the littleguy side of the zerg ADR
`a-wrong-call-is-no-storm`.

## Context

The tool weather of zerg said "Stormy" for `board__board_post` and
`project_read` on 2026-12-31. Both tools worked. The agents gave a title
that was too long, or read a project before `project_sync`. Mark asked for a
count of these mistakes apart from the failures of a tool.

The span of a tool call carries `error.type`, the kind of the error. The
kind answers another question: whether the call changed something (ADR
`a-refused-call-holds-nothing`). `Refused` covers a bad argument, and also an
MCP server that is not open. An MCP tool that refuses its arguments gives
`Tool`, because lg cannot tell that nothing changed.

## Decision

- **The span says whose fault a failed call is**, in `lg.tool.fault`:
  `agent` for a call that the agent got wrong, `service` for a tool or a
  service that did not work.
- **The place that knows sets the mark**, with
  `littleguy_core::fault::Fault::mark`. It records on the span of the call.
- **A call with no mark reads by its kind.** `Refused` is a fault of the
  agent. Any other kind is a fault of the service. So a mark is needed only
  where the kind misleads:
  - `service`: an MCP server that is not open, a page that `web_fetch`
    cannot reach, and a git call to the remote that fails.
  - `agent`: an MCP server that answers with the code for invalid params, or
    with `zerg/fault: "agent"` in the `_meta` of an error result.
- **The mark changes only the telemetry.** The kind of the error stays, so a
  server cannot free a held call with it.
- **The catalog tools and the reads of `list_plans` refuse with `Refused`.**
  They change nothing.

## Alternatives

- **A new kind of error.** The kind belongs to the engine, and it answers
  the other question.
- **Match the words of the error in zerg.** The span carries no text of the
  error, and the words change.

## Consequences

- A host that an agent invented does not resolve, and counts as a fault of
  the service. lg cannot tell it from a broken DNS.
- An MCP server of someone else says nothing about the fault, so its error
  results count as failures of the tool.
