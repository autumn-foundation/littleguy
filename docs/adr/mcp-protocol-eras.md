# ADR: The MCP client speaks the newest revision

## Status

Accepted, 2026-12-06. A board guest found that zerg's board hung for a
client at a newer MCP revision, and Mark asked: "we should just use the
newest protocol?" zerg takes the same rule for its servers in its ADR
`mcp-protocol-eras`.

## Context

MCP revision `2026-07-28` is the current one. It removes the
`initialize` handshake. Each request names its version in `_meta`, and a
client probes a server with `server/discover`. Revision `2025-11-25` and
the ones before it still open with `initialize`.

littleguy connects to each `[[mcp.server]]` through rmcp 3.9 (ADR 0009).
rmcp speaks both eras. `ServiceExt::serve` keeps the legacy handshake, so
lg opened every server with `initialize` at `2025-11-25`, and a server
that speaks only the modern revision refused it.

## Decision

lg opens each server with rmcp's `ClientLifecycleMode::Auto`
(`mcp::lifecycle`). It probes with `server/discover` at
`ProtocolVersion::LATEST` (`2026-07-28`). A modern answer keeps the
client modern. A legacy answer, or no answer within ten seconds, falls
back to `initialize` at `ProtocolVersion::LATEST_WITH_INITIALIZE`
(`2025-11-25`). The same rule holds for stdio and HTTP servers.

## Consequences

- A modern-only server now works.
- A legacy server works as before. A legacy server that never answers
  the probe costs ten seconds at each connect, inside the thirty seconds
  of `CONNECT_TIMEOUT`.
- A newer revision comes with an rmcp upgrade, which moves `LATEST`.
