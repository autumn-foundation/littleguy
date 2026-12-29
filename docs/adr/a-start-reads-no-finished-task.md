# ADR: A start reads no finished task

## Status

Accepted, 2026-12-29.

## Context

`autumn-coder` was upgraded twice on 2026-12-29. Its two starts took 1,006 s
and 907 s, and the agent answered 503 all that time. The step "the open of
the daemon" took 776 s and 752 s of them. The logs put about 12 minutes of
each step before the first statement on the stores of `lg`, and the open of
the runtime file is what runs there. The start before took 319 s.

At each open the engine puts the tasks that a stopped process left behind
back in the queue:

```sql
UPDATE harvest_tasks SET state = 'PENDING', reclaims = reclaims + 1
WHERE state = 'RUNNING'
```

No index of autumn-harvest 0.12 serves this statement, so SQLite reads the
whole table. A task keeps its input until retention removes it, 30 days by
default, and the input of a model call holds the conversation. The runtime
file of `autumn-coder` is about 2.8 GB. The state comes after the input in a
row, so SQLite reads each input to reach it.

In a test, an open of a file with 12.6 MB of finished tasks read 13.3 MB.

## Decision

`lg` adds a partial index of the running tasks before the engine opens the
file (`littleguy_stores::runtime_start`). The index holds the rows with
`state = 'RUNNING'` only, so SQLite uses it for the statement above, and the
open reads no finished task.

- The connection never checkpoints, because the replicator is the one
  checkpointer.
- An index that does not build is a warning. The engine then opens the file
  as before.

## Rejected

- **Wait for the engine.** The fix belongs there too. It reaches `lg` only
  with the next release of autumn-harvest, and each upgrade until then costs
  the same minutes.
- **A shorter `[runs] keep_days`.** It makes the file smaller, but it deletes
  the run logs of the owner. That is the choice of the owner.

## Consequences

- The first start with this version still reads the table once, to build the
  index. Each later start does not.
- Each claim and each end of a task also changes the small index.
- An older `lg` opens the file as before. The index does no harm there.
- The time on a Sprite is not measured yet. A full read of the file is the
  only work of the engine at an open that grows with the file, but the disk
  of that Sprite was also slow at the time.
- Drop the index when the engine has one of its own.
