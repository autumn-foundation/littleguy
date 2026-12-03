# ADR 0052: Camel routes that wait for the reply

## Status

Accepted, 2026-12-03. It amends ADR 0003.

## Context

A camel route feeds the assistant in one direction (ADR 0003). A route
that expects an answer, such as an HTTP or messaging route, cannot use
the assistant.

The engine facts:

- harvest-camel does request and reply with `harvest-external:`. The
  SQLite engine refuses external activities (autumn-harvest#2607).
- The `harvest:` bridge applies a batch, and then the daemon drives the
  assistant. After a drive, the state holds only the answer of the last
  op. The answer of one message in a batch is not known.
- A `UserMessage` op always runs attended. The engine has no read-only
  flag for one message. A `ToolPolicy` sees the run id of each call.
- `Daemon::handle` already runs one op and finds its answer. It returns
  `Busy` while a call waits for an approval.

## Decision

1. **A route option marks a route request and reply.**

   ```toml
   [[camel.route]]
   id = "ask"
   from = "direct:ask"
   prompt = "Answer the caller."
   reply = { timeout_secs = 120, actions = false }
   ```

   `timeout_secs` is 1 to 3600, 120 by default. A reply route reads from
   a component that has a caller: `direct:` today. `direct:` is for a
   reply route only, and a reply route on `file:` or `timer:` is an
   error.
2. **A reply route does not use the `harvest:` stream.** Its last step
   sends the message to the job loop of the daemon and waits. The daemon
   runs it through `Daemon::handle`, as it runs a chat message. The
   answer becomes the exchange body. A failure, a busy assistant or a
   timeout fails the exchange, and the caller sees the error.
3. **The message id stays the idempotency key.** The id is
   `camel:<route>:<id>`, from the `LittleguyMessageId` header as before.
   The engine dedupes the op on it. The daemon keeps each reply in
   `camel_replies` in `memory.db` (schema 12), by the message id. A redelivered
   exchange gets the kept reply, and the model does not run again. A kept
   reply survives a restart. The newest 4,096 replies stay.
4. **An unattended run stays read-only by default.** No person is there
   when a reply route asks. So the run of its op refuses each tool call
   that writes or acts outside, as a heartbeat does. `actions = true`
   lets the route act. The engine cannot mark one op read-only, so the
   daemon does it:
   - Before the op, the daemon knows its run id and holds it in
     `guard::Unattended`. With no run yet, the daemon holds each run
     that calls a tool in the op.
   - A policy around the approval gate refuses `write` and `external`
     calls of a held run, with the read-only rule of the engine.
   - The held run id goes into the reply row. A start holds the newest
     ids again, so a crash in the op keeps the rule.
5. **A reload changes reply routes in place** (ADR 0018). A changed
   route stops and starts with its new option. A reply that waits keeps
   its own timeout.

```mermaid
sequenceDiagram
  participant C as caller
  participant R as reply route
  participant L as job loop
  participant S as memory.db
  C->>R: exchange (LittleguyMessageId)
  R->>L: Ask(camel:route:id, text)
  L->>S: kept reply?
  alt kept
    S-->>L: reply
  else new
    L->>L: hold run id, handle(op, key = message id)
    L->>S: keep reply
  end
  L-->>R: reply or error
  R-->>C: exchange body = reply
```

## Consequences

- A reply route has no dead letters and no ack. The caller gets each
  error and can send again with the same id.
- An op that waits for an approval answers with the waiting text. That
  text is the kept reply. The answer after the decision does not reach
  the caller.
- A held run can still change the workspace and the notes (`internal`).
  The engine discards those changes in a read-only run, and this policy
  does not.
- A crash before the first tool call of the first op of the assistant
  loses the hold. Each later op has its run id before it starts.
- No component that takes calls from the network is on. `direct:` takes
  calls in the process only. A hook on `lg serve`, or a messaging
  component, is later work. A second HTTP server is not allowed (ADR
  0014).
- A message from a reply route does not mark that a person wrote, so it
  does not start a new chain of follow-ups.
