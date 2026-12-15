# ADR: The folders that the config names

## Status

Accepted, 2026-12-15. Issue #121.

## Context

`[skills] dir`, `[scripts] dir` and `[projects] dir` name folders. The
README and ADR 0046 show `dir = "~/notes/skills"`. The config kept the
text as it was. Nothing expanded `~`. So the daemon read a folder named
`~` in its working folder, found no skills and gave no warning. An
accepted script went to `<cwd>/~/notes/scripts`. A relative skills or
scripts folder started at the working folder, but a relative projects
folder started at the folder of the config file.

## Decision

- Each of the three folders is placed once, when the config loads: at
  start, at each reload and in `lg run`. The daemon then reads an
  absolute path.
- `~` alone is `$HOME`. `~/rest` is `$HOME/rest`.
- An absolute path stays as it is.
- A relative path starts at the folder of the config file. With no
  config folder, it starts at the working folder.
- The config fails with an error that names the key when:
  - the path is empty,
  - the path starts with `~user` (the home of another user), or
  - the path starts with `~` and `HOME` is not set.
- A flag such as `lg run --skills-dir` is not placed. It starts at the
  working folder, as a shell path does.
- `littleguy-core/src/folder_path.rs` decides the shape of a path from
  its bytes. `formal/verus/src/folder_path.rs` proves that each path has
  exactly one shape, and that a relative path never starts with `~` or
  `/`.

## Consequences

- The README examples work as written.
- A relative `[skills] dir` or `[scripts] dir` now starts at the config
  folder, not at the working folder. The three folders follow one rule.
- A script that an older build wrote to a stray `~` folder stays there.
  Move it to the scripts folder by hand.
- Other paths of the config, such as `[disk] roots`, do not change.
