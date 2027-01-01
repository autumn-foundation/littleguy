# ADR: A late MCP server keeps its tools

## Status

Accepted, 2026-12-28. It changes how the open of ADR 0009 lists the tools.

## Context

`lg serve` lists the tools of each MCP server once, at its start. A server
that did not answer within 30 seconds gave no tools until the next restart.

On 2026-12-28 a fleet upgrade restarted 13 agents at once. The shared index
did not answer 10 of them within 30 seconds. The index answered other calls
later that day, but those agents had no tool to call it with for more than
12 hours. The log had one warning per server, and nothing tried again.

## Decision

- **The daemon keeps the last tool list of each server**, in
  `mcp-tools.json` beside the database. A server that does not list at a
  start keeps the tools of that list. The first call of such a tool opens
  the connection, as it already does after a closed one.
- **The list holds only what the server said.** The labels, the effect and
  the kept tools come from the config at each start. A list counts only for
  the same address, and the file holds a digest of the address, because a
  URL can hold a secret.
- **With a saved list, allow two seconds in all** to connect and list
  (#785). One full attempt could still block owner commands for 30 seconds
  just waiting for a connection. A short refresh lets a responsive server
  change its tools without making a slow one hold up the daemon. A server
  that always takes longer needs a start without its saved list to refresh.
- **A server with no saved list gets three tries** on timeout. Each try
  allows 30 seconds to connect and another 30 seconds to list.
- **The servers open at once.** Two servers that sleep cost the time of one.

A server whose token variable is not set gives no tools, as before, because
no call to it could work.

## Consequences

- A tool that the server dropped or changed since its last list stays until
  the next start that reaches the server. A call of it returns the error of
  the server.
- A server that refuses the token at a start also keeps its tools, and each
  call fails with its reason. The client does not tell a refusal from a
  fault.
- The tools at the head of the prompt stay the same across such a start, so
  the prompt cache holds.
- An agent that already lost its tools gets them back at its next start.

## Not chosen

- **Add the tools to a running daemon.** The engine takes its tools at
  start, and a change would miss the whole prompt cache.
- **Restart when the server answers.** A restart copies the runtime file to
  the replica, and stops the work of the agent.
