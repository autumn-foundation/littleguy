# ADR: The folders that the config names

## Status

Accepted, 2026-12-15. Fixes issue #121. Amends ADR 0024 and ADR 0046.
Amended 2026-12-24: `[san_mateo] catalog` takes the same rule (issue #591).

## Context

`[skills] dir`, `[scripts] dir` and `[projects] dir` name folders. The
README and ADR 0046 show `dir = "~/notes/skills"`. The config kept the
text as it was. Nothing expanded `~`. So the daemon read a folder named
`~` in its working folder, found no skills and gave no warning. An
accepted script went to `<cwd>/~/notes/scripts`. A relative skills or
scripts folder started at the working folder, but a relative projects
folder started at the folder of the config file.

## Decision

- littleguy expands each of the three folders once, when it loads the
  config: at the start of `lg serve`, at each reload, in `lg run` and in
  `lg acp --run`. After that, the daemon uses the expanded path.
- `~` alone is `$HOME`. `~/rest` is `$HOME/rest`.
- An absolute path stays as it is.
- A relative path starts at the folder of the config file. littleguy
  makes that folder absolute first. With no config folder, the path
  starts at the working folder.
- The config fails with an error that names the key when:
  - the path is empty,
  - the path starts with `~user` (the home of another user), or
  - the path starts with `~` and `HOME` is not set.
- At the start, such an error stops littleguy. At a reload, the error
  refuses the new config, and the old config stays.
- `[san_mateo] catalog` names a file, not a folder. It takes the same
  rule. Before, a relative catalog started at the working folder, and the
  error of a missing file did not name that folder. Now the error gives the
  full path.
- A flag such as `lg run --skills-dir` is not expanded. A relative flag
  starts at the working folder, as a shell path does.
- `crates/littleguy-core/src/folder_path.rs` reads the shape of a path
  from its bytes. `formal/verus/src/folder_path.rs` proves that each path
  has exactly one shape, and that a relative path never starts with `~`
  or `/`.

## Consequences

- The README examples work as written.
- A relative `[skills] dir` or `[scripts] dir` now starts at the config
  folder, not at the working folder. Move the files to the new folder by
  hand. Until then, the skills do not load and the scripts show as
  missing.
- A relative `[san_mateo] catalog` also starts at the config folder now. If
  the file is not there, `lg serve` stops at start and names the full path.
- An older build wrote accepted scripts to a folder named `~` in its
  working folder. These files stay there. Move them with a quoted path,
  such as `mv './~/notes/scripts/'* ~/notes/scripts/`. Never type an
  unquoted `~` after `rm`: the shell expands it to your home folder.
- A deployment with `~` in a folder and no `HOME` now fails at start.
- In the container image, `~` is `/home/lg`. That folder is not on the
  `/data` volume, so its files go when the container goes.
- This rule does not apply to other paths of the config, such as
  `[disk] roots`.
