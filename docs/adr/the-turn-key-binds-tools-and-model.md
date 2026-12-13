# ADR: The turn key binds the tools and the model

## Status

Accepted, 2026-12-10. It follows ADR `the-cache-is-measured-and-priced`
and changes the replay of thinking blocks that the Claude adapter has
kept since its port from autumn-harvest.

## Context

`ChatMessage` has no place for a thinking block. So `ClaudeModel` keeps
the raw blocks of each assistant turn and sends them back on the next
request. It finds a turn by its key: a hash of the context before the
turn and of the turn's own text and tool calls. The context was the
system text and the messages.

On Opus 5.5, the signature of a thinking block binds more than that. It
binds the system prompt, the tools as a set sorted by name, every message
before the block and the model. The API refuses a block whose signed
prefix changed. The old key had four gaps:

- **The tools were not in the key.** A tool set that changed between two
  calls of one conversation still replayed the old blocks. A config
  reload, a new MCP server or a capability that adds a tool changes the
  set.
- **The model was not in the key.** A model switch replayed blocks that
  another model signed.
- **A fallback answer was kept.** The server-side fallback can answer with
  another model. Its thinking is signed by that model, and the next
  request goes to the model asked for.
- **A lost turn could leave a hole.** The API takes a history with a
  leading run of thinking blocks removed, a trailing run, or all of them.
  It refuses one with a block removed from the middle. The memory map had
  no cap and no order, a turn file could fail to write while a later one
  did, and nothing checked that the blocks before a replayed turn were the
  ones it was signed after.

Two smaller faults sat beside them. A turn file that failed to write
failed the call, after the call was paid for. And the turn directory grew
without end.

## Decision

- **The head of the key holds what the signature binds.**
  `claude::turn_context(request, model)` starts with
  `{"system": ..., "tools": ..., "model": ...}`. The tools are the bytes of
  `claude::wire_tools`, which `request_body` sends too: the name, the
  description and the input schema of each. The head sorts them by name,
  because the signature binds them as a set. So a new order keeps the key,
  and any other change drops every replayed turn. `eager_input_streaming`
  is a delivery setting of a stream, not part of the tool, so the key
  leaves it out. The model is the model asked for, with no settings.
- **A raw turn replays only after the messages it followed.** A kept turn
  holds `sent_before`: the digest of the messages that the request that got
  it sent, raw blocks included, with no `cache_control` mark.
  `request_body` builds the messages in order and keeps a running digest.
  It replays a turn only when the digest so far equals `sent_before`.
  Otherwise the turn goes as text and tool calls. So an earlier turn that
  lost its blocks drops every later turn that was signed after them. Each
  replayed block then follows exactly the bytes that it was signed after,
  whatever the store lost, and the API never sees a hole. A property test
  checks it over random losses, thinking and fallbacks.
- **A fallback answer keeps nothing to replay.** `claude::replayable` gets
  the model asked for. A body whose `model` names another model gives
  `None`. A dated snapshot of the same model, such as
  `claude-opus-5-5-20261101`, is the same model. The text and the tool
  calls of the answer still map, so the run goes on. The next request
  sends that turn without thinking, which the API takes.
- **A turn file that cannot be written does not fail the call.** The
  memory keeps the turn first. `finish` logs a warning for the file and
  returns the answer.
- **The memory keeps 1024 turns and drops the oldest first.** The default
  window of 80 messages holds about 40 assistant turns of one
  conversation, more inside one long tool loop,
  and a turn holds a signed block of some kilobytes. So 1024 turns cover
  many conversations in little memory, and the turn directory holds the
  rest. Within one conversation an older turn comes first, so the memory
  drops thinking from the front.
- **The turn directory drops a file older than a week.** The first write
  of a process prunes the directory, and then one write a day. Only a
  regular file whose name ends in `.json` or `.tmp` goes. A failure only
  logs a warning. A conversation idle for a week has a new memory
  snapshot and a trimmed window, so its old turns miss anyway.

## Consequences

- **Each turn file from before the upgrade misses once.** The key
  changed, and the file shape changed from a list of blocks to an object
  with `sent_before` and `blocks`. A file of the old shape reads as a
  miss. So the first request of each conversation after the upgrade sends
  its old turns without thinking. That removes all of them, which the API
  takes. The pruning removes the old files within a week.
- A change of the tools or the model drops the thinking of the whole
  window. The cached prefix misses at the tools anyway, so the drop costs
  the model its earlier reasoning, not a second cache write.
- A lost early turn now drops the thinking of every later turn of its
  conversation, where the API would take a leading run removed. Turns go
  oldest first only past 1024 turns in memory and a week on disk, so this
  is rare. It buys a replay that is never refused.
- The key hashes the tool schemas once for each assistant turn of a
  request. The engine window keeps that to about 40 copies of the tool
  bytes by default.
- The digest of each kept turn costs one pass over the messages of its
  request, and the replay one pass in all.
- A model alias that moves to a new snapshot keeps its key. The blocks of
  the old snapshot may then be refused once. The adapter cannot know the
  snapshot before it asks.
