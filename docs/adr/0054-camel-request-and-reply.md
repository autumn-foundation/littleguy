# ADR 0054: Camel routes that wait for the reply

## Status

Accepted, 2026-12-03. It amends ADR 0003. Amended 2026-12-03:
[ADR 0055](0055-camel-routes-call-providers-through-san-mateo.md) adds
steps, and `direct:` routes that the assistant calls with `tool`.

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
   error. Two reply routes cannot read from one endpoint.
2. **A reply route does not use the `harvest:` stream.** Its last step
   sends the message to the job loop of the daemon and waits. The daemon
   runs it through `Daemon::handle`, as it runs a chat message. The
   answer becomes the exchange body. A failure, a busy or paused
   assistant, or a timeout fails the exchange, and the caller sees the
   error. A message whose caller left before its op runs no op.
3. **The message id stays the idempotency key.** The id is
   `camel:<route>:<id>`, from the `LittleguyMessageId` header as before.
   The engine dedupes the op on it. The daemon keeps each reply in
   `camel_replies` in `memory.db` (schema 13), by the message id. A
   redelivered exchange gets the kept reply, and the model does not run
   again. A kept reply survives a restart. The newest 4,096 replies stay.
   - Before the op, the daemon records the run that the op is to take in
     `camel_runs`. When a failure or a crash loses the reply, the engine
     reports a duplicate on the redelivery. The transcript then gives the
     answer, but only while the run of the op is the last run.
   - An op that waits for an approval keeps no reply. A redelivery after
     the decision gets the answer.
4. **An unattended run stays read-only by default.** No person is there
   when a reply route asks. So the run of its op may call only the tools
   that read (`read-only`). `actions = true` lets the route act, and the
   approval gate still decides. The engine cannot mark one op read-only,
   so the daemon does it:
   - Before the op, the daemon knows its run id and holds it in
     `guard::Unattended`. A policy around the approval gate refuses each
     other call of a held run, and of each run that it starts.
   - While the op runs, the daemon also holds each run that calls a
     tool. So a tick that takes the run first changes nothing, and the
     first op of the assistant, with no run id yet, is held too.
   - The held runs go into `camel_runs`. Each start holds the newest
     runs again, so a crash in the op keeps the rule.
   - When the engine takes no op, the daemon frees the run again, so the
     next op of the owner may act.
   - Camel text comes from outside, so the op marks untrusted input for
     `approve = "untrusted"` (ADR 0033).
5. **A reload changes reply routes in place** (ADR 0018). A changed
   route stops and starts with its new option. A stop fails each
   exchange of the route that waits, at once, so the job loop does not
   wait for it.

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
    L->>S: record run id (camel_runs)
    L->>L: handle(op, key = message id)
    L->>S: keep reply
  end
  L-->>R: reply or error
  R-->>C: exchange body = reply
```

## Consequences

- A reply route has no dead letters and no ack. The caller gets each
  error and can send again with the same id.
- A held run cannot keep a memory note or propose a goal, a skill or a
  patch (`internal`). The engine read-only mode discards those changes.
  This policy refuses them.
- A crash before the first tool call of the first op of the assistant
  loses the hold. Each later op has its run id before it starts.
- A `direct:` caller waits 30 s by default. It sets `timeout_ms` to more
  than `timeout_secs`, or it stops to wait first.
- The caller text stays in the transcript of the owner. A later run
  reads it, and the untrusted mark covers only the op itself.
- A route that feeds the `harvest:` stream, such as a `file:` route,
  brings outside text too. Amended 2026-12-11: the daemon marks untrusted
  input before the drive that runs each camel batch, as it does for the
  op of a reply route. Amended 2026-12-14: that mark also taints each
  proposal of the drive, so the council leaves it to the owner (ADR 0027).
- A route with `actions = true` can make the assistant wait for an
  approval. Until the decision, each other message gets `Busy`.
- Read-only is not private. The run reads the notes and the tools of the
  owner, and its answer goes to the caller. A kept reply is found by its
  message id only. Before a component takes calls from the network, a
  reply route needs its own agent, or a caller check. `direct:` takes
  calls in the process only. A hook on `lg serve`, or a messaging
  component, is later work. A second HTTP server is not allowed (ADR
  0014).
- A message from a reply route does not mark that a person wrote, so it
  does not start a new chain of follow-ups.
