# ADR: An older build opens no newer file

## Status

Deferred, 2026-12-28. A Keystone run wrote it. Review by 2027-06-28.

## Context

`SqliteStores::open` refuses a file whose `user_version` is above its own
`SCHEMA_VERSION`. So each new version is a one-way door for the owner: after
one start of the new `lg`, the old `lg` does not start on that file.
Several ADRs name this for their own version. None decides it for all.

Evidence, from `main` at 3b972859:

- 33 of the 405 changes to `main` from 2026-12-06 to 2026-12-27 raised the
  version, from 16 to 49. A step back of 1 hour crosses a new version for
  34% of the changes, a step of 24 hours for 84%, and a step of 7 days for
  all.
- Of the 48 steps from version 1 to 49, 47 leave each table, column and key
  that an older build uses. Version 34 does not: it drops
  `approvals.call_id`.
- A spike ran `lg run`, with the offline model, from 1 day back (version 47)
  and from 7 days back (version 36) on a file of version 49. Both exit
  with 2. With `user_version` lowered by hand, both run two tasks, and
  today's `lg` then opens the file again. The spike called no tool and
  asked for no approval.
- Nothing needs a step back today. `main` has no `v*` tag, so no fleet pins
  a release. No issue reports a step back that failed.

## If nothing changes

For the next 12 months a bad `edge` is fixed forward. An owner who must go
back loses the writes since a copy of the older file. That is a cost only
once somebody goes back.

## Decision

- Wait. An older build still refuses a newer file. This is safe: an old
  build may not know a column that guards something, such as
  `approvals.subthread`.
- The later answer is a floor: the file names the oldest version that may
  open it, and a change that an older build must not miss raises it. To add
  a floor is a two-way door, below 1 engineer-week by estimate. A build
  from before the floor never learns it. So the floor ships at least one
  release before the first step back that needs it.
- The seam stays open. Each upgrade only adds: a new table, or a new column
  that is nullable or has a default. The test
  `crates/littleguy-stores/tests/an_older_build_keeps_its_file.rs` upgrades
  a file of version 49 and fails on any other change. A new version edits
  nothing in it.

Revisit at the first of these:

- Somebody prepares the first `v*` tag. The floor belongs in that release.
- An owner must go back to an older `lg`.
- The test fails for a change that has no additive form.
- 2027-06-28.

## Consequences

- The test sees the shape only. An upgrade that rewrites rows (versions 29,
  34, 38 and 41 do), or that gives an old row a new meaning, still needs a
  reader.
- The store file is not the only bar. An older `lg` also cannot replay a
  run that the engine recorded with the patch markers of `[reversibility]`
  (issue #475). A floor does not change that.
