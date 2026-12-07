# ADR 0055: camel routes call providers through San Mateo

## Status

Accepted, 2026-12-03. It amends ADR 0003 and ADR 0054.

## Context

A camel route in littleguy is a pipe into the assistant (ADR 0003). It
reads from `file:`, `timer:` or `direct:`, and its one step is the
assistant: the `harvest:` stream, or the job loop of a reply route
(ADR 0054). Nothing in a route calls the outside world.

The assistant reaches a provider API in a second way, the `api_get` and
`api_send` tools (ADR 0031). They call the San Mateo proxy directly, with
no camel in the path.

So camel is not the integration layer. Its value is the pattern: an
endpoint URI that names a system, routes that chain steps, and a component
for each system. `san-mateo-camel` 0.1 is a camel producer for San Mateo.
A `san-mateo:<integration>?path=...` step sends the exchange body through
the San Mateo proxy, with the stored credential, and the reply becomes the
body. It builds on camel 0.57, the version that littleguy runs.

The facts that bind the design:

- San Mateo already runs in `lg serve` (`[san_mateo]`, feature `oauth`).
  Each owner has one environment, and a connection per integration. The
  newest connection of the owner is the one that the API tools use.
- The endpoint options of `san-mateo-camel` fix the connection, the
  method and the path. With `allowHeaderOverrides`, headers of the
  exchange can change them.
- A `direct:` route takes calls in the process only.
- An unattended run is read-only by default. A tool that can change
  something waits for the owner.

## Decision

1. **A route has steps.** `to` is a list of endpoint URIs. The steps run in
   order after `from`, and before the end of the route: the `harvest:`
   stream, the ask of a reply route, or the caller of a tool route.

   ```toml
   [[camel.route]]
   id = "notifications"
   from = "timer:gh?period=900000"
   to = ["san-mateo:github?path=/notifications"]
   prompt = "New GitHub notifications. Tell me what needs me."
   ```

   A step reads from `san-mateo:` today. A new component joins the list
   in `CAMEL_STEP_SCHEMES` with its own checks.
2. **littleguy registers `san-mateo:` on its own San Mateo.** Feature
   `camel-san-mateo` needs `camel` and `oauth`. The component wraps the
   component of `san-mateo-camel`:
   - The environment is the environment of littleguy. A step may not set
     `environment`.
   - A step may not set `allowHeaderOverrides`. Text from outside, or from
     the model, never picks the connection, the method or the path.
   - The integration must be one of `[san_mateo]`.
   - A step with no `connectionId` takes the newest connection of the
     owner at each call, as the API tools do. A connection that the owner
     makes after the start works at once.
3. **A timer route with steps keys each message by its body.** A poll
   that gets the same answer again has the same message id, so the engine
   runs no op for it. A file route keeps the id of its file.
4. **A route can be a tool of the assistant.** A `direct:` route with
   `tool = { description, timeout_secs }` is a route that the assistant
   calls. A `direct:` route sets exactly one of `reply` and `tool`.
   - The tool sends `body` to the route, and returns the reply body,
     with the status of the last `san-mateo:` step.
   - A route whose steps all use `GET`, `HEAD` or `OPTIONS` is read-only.
     `call_route` calls it, and a held run may call it too.
   - Any other route is `send_route`. Its effect is `external`, and each
     call waits for the owner, as `api_send` does.
   - The header `LittleguyMessageId` is the run id, the tool round and
     the call id (`littleguy_core::call_key`, issue #139).
     `send_route` also sends it upstream as `Idempotency-Key`, so a
     provider that supports the header runs a retried call once.
   - The owner writes each tool route. The model picks a route and a
     body, never a host, a path or a method. `api_get` and `api_send`
     stay for open calls.
5. **A reload changes steps and tools in place** (ADR 0018). A changed
   route stops and starts again. The tools read the running routes at
   each call, so a removed route fails its next call with a reason.

```mermaid
flowchart LR
    T[timer: or file:] --> S1[san-mateo: step]
    S1 --> H[harvest:littleguy]
    H --> A[assistant]
    A -->|call_route / send_route| D[direct: tool route]
    D --> S2[san-mateo: step]
    S2 -->|reply body| A
    S1 --> SM[San Mateo proxy]
    S2 --> SM
    SM -->|stored credential| P[(provider API)]
```

## Consequences

- An owner wires a provider into littleguy with config, not code: a poll
  that feeds the assistant, or a fixed call that the assistant makes.
- The credential stays in San Mateo, as with the API tools. A route
  cannot change the host: San Mateo checks `baseUrlOverride`.
- A tool route has a fixed path. A call that needs a path from the model
  stays with `api_get` or `api_send`.
- A timer route with steps runs no op for an answer that it saw before,
  also after a change and a change back. Its prompt should say what to
  look for, not assume news.
- An answer of a provider is untrusted text and private data. Both tools
  carry the labels of `api_get`, so the flow rules see them.
- A build without `camel-san-mateo` fails `lg serve` at start on a
  `san-mateo:` step, and names the feature.

## Amendment, 2026-12-07: camel 0.72 and idempotency keys

San Mateo 2026-12 moves `san-mateo-camel` to camel 0.72, and littleguy
moves with it (harvest-camel 0.6). The component no longer sends a `POST`
or `PATCH` again after a 5xx, a 408, a 425 or a network error, unless the
call has an idempotency key. So each `san-mateo:` step with a method that
is not idempotent gets the key `lg:<route>:<message id>:<hash of the
step URI>`, unless the exchange has one. A `send_route` call keeps its
own key, the run and the call id. A file that is read again keeps its
message id, so the provider sees the same key. An owner who wants the old
retry sets `retryNonIdempotent=true` on the step.
