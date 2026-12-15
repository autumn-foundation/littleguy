# ADR: A lost answer goes out again

## Status

Accepted. It fixes issue #191.

## Context

An approver presses Approve. The daemon resumes the run and sends its
answer. Two sends can fail:

- `gate::finish` closes the approval, then sends the answer to a chat
  requester.
- `resume_after_press` sends the answer of a CLI requester to the
  approver.

A failed send only logs. The approval is closed, so a second press does
not send the answer. The answer is lost. This occurs on native Discord
and Slack, and through the zerg relay. The relay press hook answers 200,
so zerg does not retry.

## Decision

The daemon keeps each answer of an approval in `memory.db` until a send
of it works.

1. The daemon writes the answer to the `kept_answers` table, keyed by
   the approval. Then it closes the approval. Then it sends.
2. A send that works deletes the row.
3. A send that fails sets the time of the next try. The kernel
   `answer_retry::next_try_ms` gives the time. The first wait is 5
   seconds. Each wait is two times the last, to a maximum of 10
   minutes. After 16 failed sends, the daemon deletes the row and logs.
4. Each tick sends the rows that are due, before the held messages.
5. The hook status gives the time of the next try as the next wake, if
   it is before the engine wake. So zerg wakes a paused Sprite for it.

The table keeps 100 rows at most. A new row deletes the oldest row.

`formal/verus/src/answer_retry.rs` proves that a wait is 5 seconds to
10 minutes, that a wait never gets shorter, and that the retries stop.

```mermaid
sequenceDiagram
  participant A as approver
  participant D as daemon
  participant S as memory.db
  participant C as chat
  A->>D: press Approve
  D->>D: resume the run
  D->>S: keep the answer
  D->>S: close the approval
  D-xC: send fails
  D->>S: set the next try
  loop each tick
    D->>S: read the due answers
    D->>C: send
    D->>S: delete the row
  end
```

## Options

- **The relay press hook answers 503, and zerg retries the press.**
  zerg does not retry a press today, so this needs a zerg change. A 503
  also stops zerg from showing the press answer. It does not help native
  Discord or Slack. Not chosen.
- **Keep the answer in memory only.** A restart or a Sprite stop loses
  it. Not chosen.
- **Read the answer from the engine state again at the retry.** A later
  op changes the last answer, so the retry can send the wrong text. Not
  chosen.
- **Keep the answer in the store, and retry on the tick (chosen).** It
  works for each chat service, and after a restart.

## Consequences

- An answer goes out at least once. A crash after a send and before the
  delete sends it two times.
- A retried answer can arrive after a newer reply.
- The answer text stays in `memory.db` until it goes out, or until the
  daemon stops the retries. The approval arguments are there already.
- A channel that refuses each send gets 16 tries in about 1.5 hours.
