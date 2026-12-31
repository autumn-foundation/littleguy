# ADR: A tick asks the gate too

## Status

Accepted, 2026-12-31. Mark saw that the gate never runs on a heartbeat:
"The gate doesn't run on heartbeats? That seems like a problem". It
follows ADR `a-gate-picks-the-context`, which left the tick for later.

## Context

The gate names the skills and the catalog tools that fit a message. Only a
message had one. A heartbeat, a follow-up and a reflection got no names, so
such a tick finds a skill only when the model thinks of `discover_skills`.
That is the failure that the gate was built for.

Ticks are most of the work. In the four days up to 2026-12-31, the gate of
`autumn-coder` ran 10 times, and the daemon armed 131 heartbeats and 32
follow-ups there. The daemon counted no loads of a tick either. So the page
of the skills showed a skill that only heartbeats use as unused.

Three facts shape the answer:

- **The prompt of a tick is fixed.** It says "Call `list_plans`. Check on
  each goal whose `due` is true". A gate that reads it learns nothing. The
  work is in the plans.
- **The daemon writes the prompt when it arms the tick**, up to an hour
  before the tick runs. The precheck comes after that. It ends an idle
  tick with no model call, and its answer is only yes or no.
- **With no goal due, the tick picks an idea itself.** Before that, nobody
  knows what the tick will work on.

## Decision

**The gate answers where the tick reads its work: in the result of
`list_plans`.** On a tick, the daemon asks the gate about each piece of
work in that result, and puts the names beside the piece:

```json
{"id": 4, "title": "Keep CI green", "due": true, "why": "...",
 "fits": "Skills that fit this work: `fix-ci`. Read each with `load_skill` before you start."}
```

- **What counts as work.** In the listing: each due goal and each due wake.
  Read in full with `goal` or `idea`: that active goal, or that open idea.
  The open ideas of the listing get no names. The tick picks one, reads it
  in full, and gets its names then.
- **What the gate reads.** The title, the reason or the body, and the
  newest note, which says what comes next. The older notes tell of work
  that is done, and would name the skills of that work.
- **Each piece of work has its own request.** One request on three goals
  would share four names between them. The requests go out together, so the
  tick waits for one `timeout_ms` at most. The same text is asked once in
  a tick.
- **An idle tick costs nothing.** A tick that the precheck ends calls no
  tool, so it asks no gate.
- **Only names that the tick can use.** The gate asks about a catalog tool
  only when the permissions let an unattended run call it with some
  arguments. The names grant nothing: the tick rule still decides each
  call.
- **Only ticks.** A message has its gate line already. So have the op of a
  camel route and the turn of a side thread, which no person watches
  either. The engine says which runs its timer started.
- **The same gate.** `[gate]` turns it on, with the same backend, bounds
  and kinds. There is no new key.
- **The load log counts ticks.** Each tick that read its plans writes its
  rows to `gate_log`, with or without a gate, and with no message. The
  fingerprint starts with `tick/`, so the load rate of the ticks counts
  apart. A tick starts no new run of the skill evals: its list of tools is
  shorter, so its fingerprint differs from the one of the messages, and
  each turn from one to the other would run them again.

## Text from outside

A note, an idea or a wake can hold what a research read on the web.

- That text is the state of the question. The answer is one probability
  per piece of a fixed list. So the text can raise a skill or a tool that
  is there, and cannot add one or write a word of the line.
- `list_plans` carries the `untrusted_input` label, as before. The model
  reads the same text in the same result, so the tick is no less safe.
- With the `jev` backend, the text of the work now goes to TypeSafe or
  OpenRouter, as the text of a message does. An owner who does not want
  that uses `words`, or no gate.

## Options

| Option | Result |
| --- | --- |
| Put the line in the prompt when the daemon arms the tick | Rejected. The work can change before the tick runs, and each idle tick would pay for a request |
| Let the precheck answer with a line too | Rejected for now. It needs an engine change, and it cannot know which idea the tick picks |
| Add the line in a model wrapper | Rejected. The engine would not store it, so a replay could read another line |
| Ask about all goals and ideas at once | Rejected. The names would not say which work they fit |

## Consequences

- A heartbeat reads the skill of its goal by name, before it starts.
- Each piece of work costs one Jev request: about $0.0013 for a library of
  300 pieces, as for a message.
- A tick that never calls `list_plans` gets no names. A brief is one: it
  reports, and works on nothing. A `[heartbeat] prompt` of the owner that
  does not name `list_plans` is another.
- The gate asks only about skills and catalog tools, as for a message. So
  it cannot point at a tool that is always in sight, such as the index
  tools of a coding agent.
- What the tick meets after it starts, such as a failed build, is the part
  of the reflexes (ADR `a-reflex-answers-a-move`). The gate speaks at the
  start of a piece of work, and a reflex speaks in the middle.
