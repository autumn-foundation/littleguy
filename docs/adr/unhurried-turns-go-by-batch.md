# ADR: Unhurried turns go by batch

## Status

Accepted, 2026-12-06. Mark asked for the OpenRouter Batch API on the work
that no person waits for: heartbeats, reflections, research and the
council. A model with a batch price, such as
`google/gemini-4-neon:batch`, answered 404 as the live model, which is how
he found the gap.

## Context

OpenRouter takes a batch at `POST /api/v1/batches`: one model, one
endpoint and a list of requests, each with a `custom_id`. A client polls
`GET /api/v1/batches/{id}` until the status is `completed`, `failed`,
`expired` or `cancelled`, and reads each result by its `custom_id`. Most
batches end in minutes. A provider may take 24 hours, and Google Vertex 96.
A batch request costs about half of a live one. Most providers have no
cancel, so OpenRouter bills a batch that a client stops waiting for.

The batch name of a model, with `:batch`, answers 404 on the live
endpoint. The batch endpoint takes the base name.

Three facts of littleguy bound the design:

- **The engine bounds a model call.** `agent_model_turn` has a
  `start_to_close` of 15 minutes and 4 attempts. The harness gives the
  model 13 minutes of each attempt. A memory pass has the same bounds.
- **One op runs at a time.** A tick is an op in the inbox of the agent.
  The daemon drives runs inside its one job loop. So a tick that waits
  for a model holds back the next message of the owner, and every other
  job of the loop.
- **Each agent calls its own model.** A Sprite holds the key, and zerg
  does not see the calls.

### Two shapes

1. **Per agent.** The unattended calls of each lg go through the batch
   API, one request per batch.
2. **Fleet-wide.** zerg runs a model proxy that pools the unattended calls
   of every agent into one batch, and wakes each agent with its answer.

OpenRouter prices each request of a batch. A batch of one request costs
the same per token as a batch of a thousand. So pooling saves nothing.
It would add a proxy that holds the model keys, couple the latency of
each agent to the others, and need one batch per model. The rate limits
of the batch API are the only reason to pool, and no agent has hit them.

## Decision

Per agent. zerg pools nothing. Revisit only when OpenRouter answers 429
for the count of batches in flight.

- **`[model] batch = "unattended"`.** The harness holds a second model
  under the name `batch`. The heartbeat and each reflection run on it:
  the daemon puts the name in `AgentHeartbeat::model` of each arm. Each
  memory pass runs on it: `EpisodeSettings::model`. The council votes on
  it. A research sweep inside a tick takes the model of its tick. A chat,
  the brief and a booked wake keep the live model: a person waits for a
  chat, and the owner set the time of the others. `off` is the default.
  The feature `batch` builds it, and needs `openai`. Another provider
  than OpenRouter fails `lg serve` at start.
- **One request per batch.** `BatchModel` sends the body of the live call
  as the one request of a batch, under the base name of the model. The
  `custom_id` comes from a digest of the body and the draw, so two
  council members never share one answer.
- **A wait budget per tick, not per call.** `[model] batch_wait_minutes`
  bounds the total wait of one tick, across each step of its tool loop.
  The default is half the heartbeat interval, and 20 minutes at most, so
  a batch ends before the next tick is due. The budget runs from 1 to 25
  minutes. A step after the budget goes live. So a loop of ten steps
  cannot wait ten times the budget.

  The model cannot see the run of a call. Each step of one tool loop ends
  with the same last user message at the same place, so `Pace` keys the
  budget by a digest of that message and its index: the spell. A retry is
  in the same spell. A new tick has a new last message. The pace keeps
  the 16 most recent spells, so a memory pass between two steps does not
  reset the tick.
- **A slice per attempt.** An attempt waits 9 minutes at most, then fails
  with a retryable `Unavailable` error. The book in the memory store
  (`model_batches`) keeps the batch id by the digest of the request, so
  the next attempt, also after a restart, waits for the same batch and
  sends none. Three slices cover the largest budget, so the fourth attempt
  is free for the live call. The council calls its model outside the
  engine, with no retry, so its calls wait the budget in one slice, and
  its members vote at the same time.
- **A person who writes hurries every waiting call.** The serve loop reads
  each job through a queue task that never blocks. A job of a person (a
  socket request, a chat message, a camel reply route, a button press)
  raises `Pace` until the job ends. A waiting call then asks the provider
  once more and goes live. A call that starts while the pace is raised
  sends no batch. So the owner never waits for a batch, also while a tick
  holds the loop. A wake, a tick and a status read raise nothing.
- **A failure goes live.** A batch that fails, expires or is cancelled,
  or a row with an error, goes live at once. A refused submit goes live
  too. A 400, 403, 404 or 422 at submit means the model has no batch
  price or the key may not batch. Then every later call of that model
  goes live without a try until the restart, with one warning in the log.
- **A failed batch keeps its reason** (issue 231). lg logs each failed
  batch at warn, with its id and what the provider said: the `errors` and
  `error` of the batch object and its `error_file_id`, or the error and
  status of the row. A batch with the status `failed`, or a row with a
  400, 403, 404 or 422, is a refusal of the request itself. When the
  provider refuses two batches of one model in a row with the same words,
  lg marks the model refused, as for a refused submit. An expired or
  cancelled batch and an upstream fault can pass, so they count for
  nothing. A batch that answers clears the last refusal.
- **A Google batch carries one tool at most** (issue 231). The batch
  path of OpenRouter to Google files the fields of one tool under
  another. So Google refuses every line with two or more tools, on each
  endpoint, with "function 'default_api:alpha': schema at properties.b
  must be a boolean or an object", where `b` belongs to the second tool.
  The same body runs live, and a line with one tool or none runs by
  batch. Anthropic takes three tools in one line. So a call of a
  `google/` model with more than one tool goes live with no batch, and
  lg says so once at start. A heartbeat tick has tools, so it runs live
  on Gemini. A memory pass and a reflection keep the batch price. Drop
  the rule when OpenRouter fixes the conversion.
- **The kernel is proved.** `littleguy_core::batch_wait::next` decides
  each step: take the answer, wait, yield or go live. `wait_minutes`
  picks the budget. `formal/verus/src/batch_wait.rs` proves that a call
  never waits while a person waits, never waits past the budget of the
  tick or the slice of the attempt, always takes a finished batch, and
  that the budget stays in 1 to 25 minutes. Property tests cover the sum
  of the waits of one tick.
- **A `:batch` name calls the base model live.** `OpenAiModel` drops the
  suffix, and lg logs a warning that names `[model] batch`.

## Consequences

- An unattended call costs about half when its batch ends inside the
  budget. A call that goes live after it sent a batch pays for both: about
  one and a half times. Most batches end in minutes, so the mean cost
  falls. `model_batches` counts each outcome: `taken`, `live` or
  `waiting`.
- A tick takes longer: minutes in place of seconds. The budget keeps it
  under half the heartbeat interval by default.
- A batch runs on US infrastructure, with no zero data retention. An owner
  who needs either leaves batches off.
- A durable park in the engine, with no attempt bound, would allow a
  longer budget. Nothing needs it now: the budget is under the 13 minutes
  of the engine times three. It would not help the owner either: one op
  runs at a time, so a tick that waits an hour holds back the owner.
- zerg shows the two keys in the config form from the schema (zerg ADR
  `unattended-turns-by-batch`).
