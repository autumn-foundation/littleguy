# ADR: A side thread shows its cost

## Status

Accepted, 2026-12-31. It extends ADR `spend-of-an-agent`.

## Context

A side thread picks its model (ADR `a-thread-picks-its-model`), and a model is
a choice of cost. `lg spend` sums all threads in one row for each model. So an
owner with a cheap thread and a costly one cannot see which is which.

The names were wrong too. The id of a Claude model with an effort was
`claude-sonnet-5-5+effort=low`. The cost ledger of the engine takes no `=`, so
it recorded each such model as `unknown`, in one row (issue 812).

## Decision

- **One line for each chat.** After the models and the total, `lg spend` shows
  "by chat": the main chat, then each thread with its number, its name and the
  models that it called, the most expensive first. It names ten threads and
  sums the rest. With no side thread in the window, the answer is as before.
- **The lines add up.** The main chat is the total less the threads. The
  kernel `rest` does it, and Verus proves that the two shares add up. The line
  of the main chat holds the ticks, the briefs and the skill trials too.
- **The page of a thread shows its cost so far**, from its open. The list
  beside the chat asks every ten seconds, and brings the new cost with it. A
  `+` marks a floor, as in `lg spend`: a call with no price, or calls that the
  purge of `[runs] keep_days` took.
- **The protocol adds, and changes nothing.** The `spend` answer has a list
  `threads`, left out when it is empty. The rows of `models` stay, with the
  mark ` (threads)`. A thread takes the `spend` request too, and answers from
  its own ledger.
- **A setting has a `:` in a model id.** The id is
  `claude-sonnet-5-5+effort:low`, which the ledger takes. The spend cuts the
  settings, so each model has one row whatever its effort.

The feature is `thread-spend`, on by default. It needs `subthreads` and
`self-debug`. The names of the models are right in each build with
`self-debug`.

## Options

| Option | For | Against |
|---|---|---|
| **Lines in `lg spend`** | One place for the cost. No new command | The answer is longer |
| A flag `--threads` | The short answer stays | The owner must know it. A thread is what makes the cost hard to read |
| The cost in each row of `lg threads` | Beside the model | Opens the ledger of each thread on each poll of the list |
| Keep `=`, and rename in the spend | No new id | The ledger has lost the name before the spend reads it |

## Consequences

- Rows that the ledger keeps as `unknown` stay so until the purge takes them.
- The response cache keys on the id, so a Claude answer that was cached under
  the old id is asked for once more.
- The open page of a thread reads the ledger of that thread every ten
  seconds.
- A purge can take calls of a thread that `lg spend` cannot count. The page
  marks it with a `+`.
