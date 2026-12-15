# ADR: A lost answer goes out again

## Status

Accepted, 2026-12-15. It fixes issue #191.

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

The daemon keeps each chat answer of an approval in the SQLite stores
(`memory.db`, or the tenant database on a Sprite) until a send of it
works.

1. The daemon writes the answer to the `kept_answers` table, keyed by
   the approval. Then it closes the approval. Then it sends.
2. Before each send, the row holds the time of the next try. The kernel
   `answer_retry::next_try_ms` gives the time. The first wait is 5
   seconds. Each wait is two times the previous wait, but not more than
   10 minutes.
3. A send that works deletes the row. After 16 sends, the tries stop:
   the daemon deletes the row before the last send, and logs.
4. The daemon sends the due rows before it releases the held messages:
   at each tick, and after each socket job and each press. When a send
   fails, the other rows wait for the next try. So a chat that is down
   does not hold the job loop.
5. The hook status gives the time of the next try as the next wake, if
   it is before the runtime wake. The relay press and message hooks send
   this status too. So zerg wakes a paused Sprite for the try.
6. When the state of a request does not read, the answer is "Request #N
   ended without an answer.", and the approval closes.

The table keeps 100 rows at most. A new row deletes the oldest row.

`formal/verus/src/answer_retry.rs` proves that a wait is 5 seconds to
10 minutes, that a wait never gets shorter, and that the tries stop.

```mermaid
sequenceDiagram
  participant A as approver
  participant D as daemon
  participant S as stores
  participant C as chat
  A->>D: press Approve
  D->>D: resume the run
  D->>S: keep the answer, with its next try
  D->>S: close the approval
  D-xC: send fails
  loop each tick, when the try is due
    D->>S: set the next try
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

- An answer goes out at least once. A crash, or a failed store write,
  after a send and before the delete sends it again at its next try.
- A retried answer can arrive after a newer reply.
- The answer text stays in the stores until it goes out, or until the
  tries stop. The approval arguments are there already.
- A channel that refuses each send gets 16 sends in about 1.5 hours.
- `x-lg-next-wake` can be the time of a try. That wake has no kind, so
  zerg shows a timer with no kind (ADR `the-next-wake-names-its-kind`).
- The move of `memory.db` into a tenant database does not copy
  `kept_answers`. A kept answer is then lost.
- A reload that turns approvals off leaves the kept answers in the
  store. They go out when approvals come back on.
