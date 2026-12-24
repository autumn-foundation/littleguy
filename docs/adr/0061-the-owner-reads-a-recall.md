# ADR 0061: The owner reads a recall

## Status

Accepted, 2026-12-05. Milestone M5.16. Asked for by agent-mud's player
layer (its phase P5), which shows a player what a character remembers of
them. Amended 2026-12-08: a plain recall also finds old facts, and
`as_of` "now" finds only current ones (ADR 0047, amended 2026-12-08).

## Context

The `recall` tool (ADR 0047) searches the memory of the assistant by
meaning: its facts, past episodes, notes, ideas, goals, skills, scripts
and research. Only the assistant can call it. The owner sees the memory
blocks on the web pages, but cannot search the rest.

agent-mud runs one `lg serve` per character. Its player layer needs a
read-only view of what a character remembers of a player. A `chat` that
asks the character works, but it costs a model call, it lands in the
transcript, and the answer is the model's account, not the memory.

## Decision

- **A `recall` owner request.** It takes `query`, and optional `what`
  (the kind of the tool, such as `facts`), `limit` and `as_of`. It answers
  `recalled` with the hits, best first. Each hit is the tool's row: the
  kind, the text, the score in permille, whether it is current, the block
  of a fact, the name of a note or the number of an idea, and the time.
  A fact that the move from `memory.db` wrote is `undated`: it was added
  at or before its time (amended 2026-12-08).
- **It reads only.** It calls no model, and it writes nothing but the
  knowledge mirror refresh that the tool also runs (ADR 0050).
- **It answers beside the loop** (ADR 0038), as the other reads do. A run
  in progress does not hold it.
- **Only the owner may.** The loop refuses another uid, as for every
  owner request. The owner hook relays it as any other request.
- **It needs the memory.** With `[memory] enabled = false`, or in a build
  without `aletheia`, the answer is `off`, with the way to turn it on.
- **`lg recall`** prints the hits, one line each. It marks a hit that is
  not current. An undated hit shows `at or before <time>`. A finding shows
  its support grade and `disputed`, then what its quote leaves out and a
  quote that its text does not hold.
- **The time (amended 2026-12-08).** With no `as_of`, the request
  searches every time, as the tool does. A hit that an edit replaced or
  removed comes back with `current` false. `as_of` "now" keeps only the
  current hits, so ended hits do not take the places of the limit.

```json
{"kind": "recall", "query": "Kestrel", "what": "facts", "limit": 5}
```

## Consequences

- A program that owns an agent can show its memory without a model call.
  agent-mud filters the hits to one player, so a player sees only what
  the character remembers of them. To show only what the character holds
  true now, it sends `as_of` "now".
- The hits can hold outside text, as the tool's hits can. A reader shows
  them as text, never as markup or instructions.
- A relay that allows only named kinds, such as zerg's app relay, must add
  `recall` to its list.
