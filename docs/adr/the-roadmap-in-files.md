# ADR: The roadmap in files

## Status

Accepted, 2026-12-06. Mark: "we need to make roadmaps less conflicty".
zerg takes the same rule in its ADR `the-roadmap-in-files`.

## Context

Several threads open PRs at once. Each one added a row to the table in
`docs/roadmap.md`, so each merge put the next PR in conflict (#178,
#180). Each one also took the next free milestone and ADR number on its
own branch. Two branches took the same number: ADR 0052 names two files,
and #180 took ADR 0066 and M5.21 after #181 merged with both, and renumbered to 0067 and M5.22.

A `merge=union` attribute on the table does not help. GitHub does not
use it when it tests a PR for conflicts, and a union keeps both rows
when an entry changes its status.

## Decision

- Each roadmap entry is a file, `docs/roadmap/<name>.md`, with `status`,
  an optional `pr` and, for an old entry only, its `id`. Two PRs add two
  files, so they never touch the same lines.
- No table is committed. `cargo xtask roadmap` prints it from the files.
  A committed table that a generator writes conflicts as the hand-written
  one did.
- A new entry and a new ADR take a name, not a number. A name does not
  depend on another branch. ADR numbers stop at 0067. The numbered files
  keep their names, so old links work.
- `cargo xtask ci` and a test refuse a bad entry, a broken link from an
  entry, a table row in `docs/roadmap.md`, an ADR number over 0067 and
  two ADRs with one number, except the two of 0052.

## Consequences

- The roadmap has no rendered table on GitHub. The directory lists the
  entries, and the command prints the table.
- A PR cites an entry or an ADR by its name, such as "a-browse-tool".
  Old numbers (M5.12, ADR 0056) stay valid.
- A branch from before this change conflicts once on
  `docs/roadmap.md`. Move its row into a file, and its number to a name
  if it took one that is over 0067 or taken.
