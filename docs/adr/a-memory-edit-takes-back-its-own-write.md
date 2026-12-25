# ADR: A memory edit takes back its own write

## Status

Accepted, 2026-12-25, for issue #658.

## Context

ADR `the-owner-undoes-a-step` said that an undo also takes back the memory
edits of the engine. It did not. Under `[reversibility] mode = "enforce"`:

- Each memory edit asked the owner, also "Mark likes tea" in a chat with no
  outside text.
- An approval of it ended the undo of every step before it.
- No later card offered the edit, so it stayed.

Issue #658 suspected that the engine had no undo of a memory store yet. But
autumn-harvest-agent 0.12.0 has one (autumn-harvest#3051). It asks the
store: `MemoryStore::compensates`, `apply_tracked` and `undo_edit`. The
default of each one refuses, and no store of `lg` implemented them.

## Decision

- **Both stores compensate.** SQLite and AletheiaDB call `tracked_to` and
  `undo_op` of the engine, so the rules are the same in each store. No
  config.
- **An edit marks its entry.** The entry carries the key of its call. The
  undo of an add takes out only an entry with that key, so equal text of
  another run stays. The undo of a replace or a remove puts the old entry
  back at its place, with its flow labels.
- **An undo runs once.** `memory_edits.outcome` (schema 44), or `outcome`
  of an `EditKey` node, keeps what an add changed and what an undo did. A
  retry answers the same and changes nothing.
- **No undo brings back what a clear erased.** A clear deletes each edit
  key of the scope. So an undo that does not find the key of its edit gives
  `Conflict` for a replace and a remove. The stores need no generation.
- **Each wrapper passes both on.** `Route` says whether an edit is tracked,
  so `Tidy`, `Held`, `Superseding` and `Recorded` keep one path for the text
  of an edit. An undo goes to the store as it came.
- **The record follows.** `Recorded` forgets that an entry left when the
  undo puts it back.
- **A held write is a refusal.** `Held` said `Tool` for a write that waits
  for the owner. Under `enforce` the engine reads that kind as an unknown
  outcome, and holds the next edit. The write changed nothing, so it now
  says `Refused`.

## Consequences

- With `mode = "off"`, the default, an edit works as before.
- Under `enforce`, a memory edit asks nothing, as it does with `off`. The
  hold of outside text (ADR `outside-text-is-held-apart`) stays.
- Under `shadow`, a memory edit no longer counts as one that `enforce`
  would stop.
- An undo writes to AletheiaDB as an edit does. The fact that it takes back
  ends, and an entry that comes back is a new fact with the key of its
  first write. So a recall as of a past time reads the memory as it was,
  and the history shows the edit and its undo.
- The entry that the undo of an add takes out gets no record in
  `memory_left`, because the owner asked for it.
- Under `enforce`, a replace onto the text of another entry is refused. It
  would leave one text in two entries, and an undo could not tell them
  apart.
- A write that the owner keeps from the hold has no undo from a card. It is
  the decision of the owner, not a step of the op.
- An edit that an older `lg` made has no key on its entry, so no undo takes
  it back.
- An older `lg` does not open a file of schema 44.

## Alternatives

- **Correct the text of the ADR only.** The memory is the write that the
  owner most wants to take back, and the engine part is there. Rejected.
- **Keep a generation of each scope.** It needs a row that a clear does not
  delete. The edit keys already say whether a clear came between. Rejected.
