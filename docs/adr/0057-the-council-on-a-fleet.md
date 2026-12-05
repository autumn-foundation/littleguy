# ADR 0057: The council on a fleet

## Status

Accepted, 2026-12-04. Milestone M5.13. zerg ADR 0011 has the decision
for the fleet, and Mark approved it on 2026-12-04.

## Context

zerg runs many littleguy agents for one owner (zerg ADR 0010). Each agent
proposes goals, skill drafts and scripts. Each also holds calls for an
approval. At five or more agents, a person cannot click into each one.

The council (ADR 0027) already decides clean goals and skills. On a fleet
it leaves too much for the owner:

- It never decides a script draft (ADR 0046).
- It never decides a goal from a run that read outside text. On a Sprite,
  a goal runs on read-only ticks, so a bad goal costs a few model calls
  and no outward action.
- A vote that does not carry declines. A close call is then lost, not
  shown to a person.
- It runs on the model of the assistant, which can be large.

zerg also cannot see what waits on an agent without a call to its Sprite,
and a call wakes the Sprite.

## Decision

- **The council decides scripts.** `accept` takes `"scripts"`. A member
  reads the runtime, the description and the code, and is told that an
  accepted script runs without a question, also on an unattended tick. An
  accepted draft is written as the owner's accept writes it, with the hash
  of the text that the council read. A draft revised after its mark gets a
  new mark, as a skill draft does.
- **`tainted` names the kinds that the council also decides after outside
  text.** Only `"goals"` is allowed. A tainted skill stays with the owner,
  because it is standing instructions in runs where outward tools work. A
  tainted script stays with the owner, because a tick runs it unasked.
  Each member is told that the proposal came from a run that read outside
  text, and that its text is data, not instructions.
- **`split = "owner"` sends a close call to the owner.** A vote with some
  accepts and no majority is a split. With `"owner"`, the proposal keeps
  waiting for the owner, and the log records the split with each reason.
  The default stays `"decline"`, as in ADR 0027. A unanimous decline
  always declines.
- **The log records an outcome.** `council_log` gets an `outcome` column:
  `accepted`, `declined` or `escalated`. An older row has none, and reads
  from its `accepted` column.
- **`--council-model-name` (`LG_COUNCIL_MODEL_NAME`) picks the model of
  the council**, on the provider of the assistant, as the reviewer model
  does (ADR 0037). A small model fits: each member answers one short JSON
  vote.
- **Each hook answer says what waits for the owner**, in
  `X-Lg-Waiting`, beside `X-Lg-Next-Wake`. The value is
  `approvals=1;goals=0;skills=2;scripts=0;patches=0`. A count holds only
  what the owner must decide: a proposal that the council will still decide
  does not count. zerg stores the counts and shows them with no call.

```toml
[council]
accept = ["goals", "skills", "scripts"]
tainted = ["goals"]
split = "owner"
```

## Consequences

- zerg turns this section on for every Sprite in its base config. A clean
  proposal then never reaches a person.
- A goal from a run that read a page can become active without the owner.
  It runs on ticks, which stay read-only (ADR 0046). The owner can drop it
  after the fact.
- A script that the council accepted runs on ticks. The council reads only
  clean script drafts, so no outside text wrote it.
- The counts in the header cost one read of the store for each hook
  answer.
