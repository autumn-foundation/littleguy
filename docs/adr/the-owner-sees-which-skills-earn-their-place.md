# ADR: The owner sees which skills earn their place

## Status

Proposed, 2026-12-15, by the Nova persona run. It waits for Mark.

## Context

The skills library only grows. The assistant drafts skills after each
memory pass, the council accepts them, and the owner adds their own. A
skill leaves only when someone retires it, and nothing tells the owner
which ones to retire.

A kept skill is not free. Without the skill catalog, the system prompt
lists every skill. With it, each core skill of `[skills] catalog_keep`
stays in that listing. Each listed line costs its characters in every
model call. A skill behind the catalog costs no prompt, but it is one
more hit that `discover_skills` returns, and one more near name that the
model must tell apart.

The gate log already knows which skills the assistant reads. After each
message op the daemon writes a row for each skill that the op loaded
with `load_skill`, and for each skill that the gate line named, with or
without a gate (ADR `a-gate-picks-the-context`). Only the assistant
reads that log, through the `loads` view of `run_log`, and only by
fingerprint. Nothing sets it beside the folder of kept skills.

## Decision

- **One read.** A new owner read, `Request::Shelf { days }`, answers with
  `Response::Shelf { now_ms, days, partial, catalog, shelf }`. Twenty-eight
  days by default and ninety at most.
- **The standing.** Each kept skill of the folder gets one row. A skill
  that an op of the window loaded is `used`. A skill that no op loaded is
  `fresh` when its file changed inside the window, since it is too soon to
  judge, and `idle` when the file is older than the window. A file with no
  time counts as changed now, so the read never calls a skill idle that it
  cannot date.
- **The order.** Idle skills come first, the ones that the prompt lists
  first among them. Then the fresh skills, then the used skills with the
  most loads first.
- **The cost.** A row says whether the system prompt lists the skill
  (`littleguy_core::catalog::lists_skill`, the verdict of the skill lens)
  and the characters of its listing line. The answer adds up the lines of
  the idle skills that the prompt lists.
- **The advice.** With idle skills, one line names them and their cost:
  retire them, or take them out of `catalog_keep`, or turn the catalog on.
  Idle skills behind the catalog cost no prompt, and the line says so.
- **It changes nothing.** The read never retires a skill. Each name links
  to its skill on the Skills tab, where the owner retires it as before.
- **The store read.** `SqliteStores::skill_uses` sums the skill rows of
  the window by name, from the `gate_log_at` index.
  `SqliteStores::gate_log_reach` reads the rows of the log and its oldest
  time from the two ends of its ids, with no scan. The log keeps the newest
  20,000 rows. When it is full and its oldest row is in the window, the
  answer sets `partial`.
- **The kernel.** `littleguy-core::shelf` holds the standing, the order,
  the cost and the advice. `formal/verus/src/shelf.rs` proves `standing`:
  a skill is used exactly when an op loaded it, idle exactly when no op
  loaded it and its file is no newer than the window, and fresh
  otherwise. A property test checks that each kept skill gets one row and
  that the idle count and cost match the rows.
- **The feature.** `shelf`, on by default, needs `gate`, which writes the
  log. A build without it answers that the shelf is off and has no Shelf
  page. With no skills folder or no `[refine]`, the read answers off, as
  the Skills tab does.
- **The surfaces.** `lg skills shelf [--days N]`, and `/shelf` on the
  loopback pages, linked from Manage, with windows of 7, 28, 60 and 90
  days. It needs no script.

## Consequences

- The log records message ops only. A skill that only ticks read shows
  idle. A later change may log the loads of ticks too.
- A load is a call of `load_skill`, not a use of its steps. A skill that
  the model opens and ignores counts as used.
- A revised skill counts as fresh for a window after its edit, so an owner
  who just rewrote an idle skill gives it a fair new trial.
- A retired skill leaves the folder, so its old loads drop out of the read.
- The listing count is the line that the engine writes, ``- `name`:
  description``. The provider counts tokens, not characters, so the cost
  is a measure of size, not a price.
