# ADR: A short list of plans

## Status

Accepted, 2026-12-27. It amends ADR 0020 and ADR 0041.

## Context

Each heartbeat calls `list_plans` first. It returned each goal with its
reason and five notes, and each open idea with its body and five notes. The
answer then stays in the request of each later call of the tick.

On the fleet, one night of `autumn-coder` shows the cost. Its first request
of a tick held about 17,000 tokens. The request after `list_plans` held
about 10,000 more. A tick works on a due goal or on one idea, so it used a
small part of that text.

## Decision

- **A due goal shows in full.** The tick works on it now.
- **Each other goal and each open idea shows in short.** A goal keeps its
  id, status, title, check times and source idea. An idea keeps its id,
  title and filing time. Both show `last_note`, the time of the newest note.
- **One read opens one item.** `list_plans` takes `goal` or `idea`, as it
  takes `draft`. It returns that item in full in place of the list. An
  answered idea of the listing opens too. A call names one item at most.
- **The description says so.** It tells the assistant to read an item
  before it works on it. No prompt changes, so a prompt of an owner works
  as before.

## Options

| Option | Result |
|---|---|
| Keep the full list and rely on the provider cache | Rejected. A cached token still costs, and the text still fills the window. |
| Show the start of each text | Rejected. A cut text reads as the whole one, and it still grows with each idea. |
| Show fewer notes | Rejected. The bodies stay, and a due goal needs its notes. |
| A short list and a read by id (chosen) | The list grows by one line for each item. |

## Consequences

- A tick that works on an idea or on a goal that is not due makes one more
  call to read it.
- An assistant can miss a link between two ideas that their titles do not
  show. `last_note` and the title are all that it sees at first.
- The skills, the drafts and the wakes of the list stay as they are.
- The pages of the owner read the store, so they still show each text.
