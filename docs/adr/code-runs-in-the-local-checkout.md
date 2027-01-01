# ADR: Code runs in the local checkout

## Status

Accepted, 2027-01-01. It is the second move of ADR
`everything-runs-on-a-laptop`. Mark approved the list of moves: "Yes, the
whole list". It amends ADR `coding-in-a-project`.

## Context

`run_code` took a `project` only when that project lived on a project Sprite.
On a laptop, the assistant could read, edit and push a checkout, but it could
not build or test one. ADR `coding-in-a-project` planned the local run and
waited for the engine to bind a folder read-write. Engine 0.12 has that.

The tool itself also named its one place. So nothing else could plug in.

## Decision

- **`run_code` with `project` runs in the local checkout**, with the
  `[sandbox]` of the owner. The checkout is the work folder. What the code
  writes stays there, so a second build is a small one. There is no new config
  key: `[projects]` and `[sandbox]` together turn it on.
- **Each backend keeps its own isolation.**

  | Backend | In a checkout |
  |---|---|
  | `seatbelt` (macOS) | Writes in the checkout and the scratch space only. |
  | `process` (Linux) | With `files = "private"`, the private root also holds the checkout, read-write. |
  | `host` (both) | No isolation, as for each other call. |
  | `firecracker` | Refused. A microVM shares no folder with the host. |
  | `process`, and `lg` runs as root | Refused. The engine runs the code as `nobody`, who cannot write the checkout. |

- **The approval rule of `[sandbox]` holds.** A local run waits as each other
  `run_code` call does. A run that no person watches needs `unattended = true`
  on the project, as an edit does.
- **A run gets the maximum of each limit** that it does not name. A build
  needs more than a small script. `[sandbox.limits.max]` raises them.
- **The call is the same everywhere**: `project`, `runtime`, `code` and
  `timeout_secs`. The fields for scratch files are refused, because the files
  are already in the checkout.
- **Python and Node read the code from stdin.** Both look for a module next
  to the code file, which stays out of the checkout. From stdin, they look in
  the checkout.
- **A place is a trait.** `projects::code::Place` says which projects it
  takes, what the model reads about it, its longest run, and how it runs one
  call. The local checkout is one place. A project Sprite is another.
  The tool knows no more of either. A later step moves the second one out of
  this repository.
- **`tools = "shell"` works on a laptop.** It needs a `[sandbox]` that reaches
  the checkout.
- **Only a call with `project` marks the conversation as holding outside
  text.** The tool has one fixed label, and a run of the own code of the model
  would else make each later call wait.

## The daemon runs git on files that code wrote

Code can now write any file of a checkout, and `lg` runs `git` there outside
the sandbox. The git folder is outside the checkout, and `lg` reads no config
of the host. But git also runs `git status` inside each submodule, and that
call reads the config of the submodule, which is in the checkout. A filter
there is a program. We ran it: `git add -A` started the program as the user of
`lg`.

So `lg` marks each submodule `skip-worktree` in the index before a git command
looks at the checkout. Git then leaves the folder alone. The index is in the
git folder, which no code reaches, so no code can take the mark away. `lg`
never fills a submodule and refuses a branch that adds one, so the mark hides
no work.

The `host` backend isolates nothing, so this does not bound it.

## Options

| Option | Result |
|---|---|
| Copy the checkout in and out of each run | Rejected. A real repository does not fit in a call, and each build would start cold. |
| A new `[projects.sandbox]` section | Rejected. The owner would set up one machine twice. |
| Refuse a checkout that holds a submodule | Rejected. Many repositories have one, and code can add one at any time. |
| Delete the `.git` of each submodule before git runs | Rejected. Code that still runs could write it again in between. |
| `[sandbox]` with the checkout as the work folder | Accepted. |

## Consequences

- A laptop with a Mac or Linux builds and tests a project with no control
  plane.
- git does not work inside a run, since the git folder is out of reach. The
  tool says so, and names `project_status` and `propose_branch`.
- A run ends at the wall clock of `[sandbox.limits.max]`, 300 seconds by
  default. Jobs in a local checkout come next.
- On the `process` backend, a cargo build takes the toolchain of `toolchains =
  ["rust"]`. With no network it builds from the crates that the cargo home
  already has. Seatbelt has no such key: the owner lists the folders of a
  toolchain in `read_only`.
