# ADR: Coding in a project

## Status

Accepted, 2026-12-07. Mark: "thinking about how to get the littleguys to
be coding agent little guys ... once I get a github integration up ...
they should be able to start pulling repos down, and start coding, but
rust will be a problem, and that is super concentrated to MY usecase."
Mark chose to build it, engine first. The project tools are built (see
the amendment at the end). `run_code` in a project, `project_fetch` and
the toolchains needed the engine release with read-write folders
(autumn-harvest issue #2952). Engine 0.12, which littleguy uses, has it.
`run_code` in a project runs in the local checkout (ADR
`code-runs-in-the-local-checkout`), or on its project Sprite (ADR
`a-project-runs-on-its-own-sprite`). zerg ADR `repos-through-zerg` is the other
half.

## Context

We read what an agent can do with code today, on a Sprite under zerg.

**`run_code` is a calculator, not a desk.** The engine tool
(`autumn_harvest_agent::sandbox::SandboxTool`) takes one program in one
of four runtimes: `python3`, `node`, `bash` and `sh`. They are the
binaries of the host. Each call starts clean. The engine copies the
workspace into the run and copies the changed files back. The default
size bounds allow 64 files and 1 MiB of input, and return 16 files of at
most 256 KiB. The default limits are 30 s and 512 MiB, and a request can
ask for 300 s and 2 GiB at most. The workspace itself holds 10,000
files and 64 MiB, in the database. A clone of a real repository does not
fit, and its build does not fit in five minutes.

**The files are private, the network is not.** On a Sprite the code
runs on the `process` backend. With `files = "private"` (ADR 0064) each
run gets a new root: `/usr`, `/bin`, `/lib` and the other system
folders, the `read_only` folders of the config, a work folder and a
private `/tmp`. Nothing it writes outside the work folder outlives the
run. `network = true` gives the code the whole network of the Sprite.
lg has no egress proxy of its own. ADR 0063 only plans one for a
browser.

**A Sprite already has the tools.** The base image of a Sprite is
Ubuntu 25.04 with `git`, `curl`, `wget`, `build-essential` and `clang`,
and ten language toolchains: Node, Python, Go, Rust (rustup), Ruby,
Elixir, Erlang, Java, Bun and Deno. zerg's bootstrap already runs
`curl` on each Sprite (zerg ADR 0009). The zerg Fly Machine is the host
with no `curl`, not a Sprite. So Rust is not the hard part. The hard
part is the boundary: rustup keeps its toolchains under the home folder,
outside the new root, and `cargo` wants a writable cache and the
network.

**The owner already opens PRs.** `propose_patch` (ADR 0042) takes exact
edits, checks them against the repository through San Mateo, and waits
for the owner to open a draft PR. The daemon does the git data calls.
In the remote mode (ADR 0062) those calls go through the proxy of zerg,
so the token stays in zerg. That works on a Sprite today, with no
checkout. It fits a small fix. It cannot build or test.

## Decision

Add a **project**: a checkout on the disk of the Sprite, outside the
workspace, that `run_code` can work in. Nothing in it names a language.

- **`[projects]`** (feature `projects`) turns it on. It needs
  `[sandbox]` with `files = "private"`. Each project is a folder under
  `<data>/projects/<name>`, with a repository and a branch. The disk of
  a Sprite is durable, so the checkout stays across sleeps.
- **The daemon does every git call.** `project_sync` (`Internal`)
  clones or fetches through the git proxy of zerg (zerg ADR
  `repos-through-zerg`). The daemon passes its MCP token to `git` in the
  environment of that one call, never in a file. Code in `run_code`
  never sees the token, and needs no network to reach the repository.
- **The git metadata stays outside the checkout.** The daemon keeps the
  git folder of a project under `<data>/projects/.git/<name>`, which no
  run binds, and calls `git` with `GIT_DIR` and `GIT_WORK_TREE` set.
  A `.git` entry in the checkout is ignored. Each daemon call sets
  `core.hooksPath=/dev/null`, `core.fsmonitor=false` and no credential
  helper, and reads no system or global config. So code in a run can
  write any file of the checkout, but it cannot add a hook, a filter or
  a helper that the daemon later runs outside the private root.
- **`run_code` takes `project`.** The run then binds the project folder
  read-write as its work folder, instead of copying files in and out.
  The size bounds of the request no longer limit the checkout. The run
  keeps the private root, so `lg.db`, `memory.db`, the config and the
  socket stay out of reach.
- **A toolchain is config, not code.** `[[projects.toolchain]]` names
  the folders that a run may read, the variables that it gets, one
  writable cache folder and its fetch command:

  ```toml
  [[projects.toolchain]]
  name = "rust"
  read_only = ["/home/sprite/.rustup", "/home/sprite/.cargo/bin"]
  cache = "cargo"
  fetch = ["cargo", "fetch"]
  env = { RUSTUP_HOME = "/home/sprite/.rustup", CARGO_HOME = "$CACHE" }
  ```

  The paths above are an example. A project names its toolchains. zerg
  ships presets for the base image, checked on a real Sprite, so no
  owner writes this by hand. A tool that the image lacks
  goes in a custom image of Sprites 2, or in a script that the owner
  accepted (ADR 0046) and that installs into a toolchain folder.
- **Two phases: fetch, then build.** `project_fetch` fills the cache
  with the network. It runs the fetch command of each toolchain, which
  is config, not model code. A fixed command is not enough, because the
  checkout configures the tool: a `.cargo/config.toml` can name a
  `rustc-wrapper`, and an `.npmrc` can name a script shell. So the fetch
  never runs in the checkout. The daemon copies only the manifest files
  that the toolchain names (for Rust, each `Cargo.toml` and
  `Cargo.lock`) into a clean fetch folder, and runs the command there,
  in the private root, with a tool config that the daemon writes. The
  presets: `cargo fetch`, `npm ci --ignore-scripts`, `pip download
  --only-binary=:all:`, `go mod download`. The fetch still runs the
  tool on text of the repository, so it may still be steered to reach
  a host. Every `run_code` call in a project has no network, so with
  `approve = "local"` it runs unasked. Build and test run offline from
  the cache. Code from a repository (a `build.rs`, a `postinstall`)
  runs only there, with no network and no secrets. A lifecycle script
  that the fetch skipped runs in that offline phase.
- **Limits per project.** `[projects] limits` raises the wall clock,
  the CPU time and the memory of a project run, up to what the Sprite
  has. The engine maximum of the request still bounds the output.
- **The owner still opens the PR.** `propose_branch` extends ADR 0042:
  the daemon commits the project folder and pushes it to
  `lg/<agent>/<topic>` through zerg, and the proposal waits in the
  inbox as a patch does, with its diff and digest. The branch of a
  topic obeys `git check-ref-format` (kernel `branch_topic`). HEAD
  moves to the new commit only after the push succeeds, so a failed
  push adds no commit to HEAD (issue 214). Open draft PR runs
  the same `POST /pulls`. No tool merges, marks ready or pushes to
  another branch, and zerg refuses such a push as well. The amendment
  below lets the agent open the draft PR itself.

```mermaid
sequenceDiagram
  participant M as model
  participant D as lg daemon
  participant Z as zerg
  participant G as GitHub
  participant S as run_code
  M->>D: project_sync
  D->>Z: git fetch (MCP token)
  Z->>G: git fetch (owner token)
  M->>D: project_fetch (preset command, network)
  M->>S: run_code build and test (no network, unasked)
  M->>D: propose_branch
  D->>Z: git push lg/agent/topic
  M->>D: open_pr (draft, counted against its cap)
  D->>Z: POST /pulls draft
```

## Options

| Option | Result |
|---|---|
| Give the agent a shell tool on the host | Rejected. The code would see the databases, the config and the socket of the daemon (ADR 0032). |
| Clone inside `run_code` with a token in its environment | Rejected. The token would reach the Sprite, and any build script could read it (zerg ADR 0018). |
| Keep exact edits only (ADR 0042) | Kept for small fixes. It cannot build or test. |
| A build service beside zerg | Rejected for now. A Sprite has 8 CPU and 100 GB, and zerg is one small Fly Machine. |
| Toolchains installed by the agent at run time | Rejected as the default. A script that the owner accepted can still do it. |
| A project folder bound into `run_code` | Accepted. |

## Engine work

The pivot binds each `read_only` folder read-only, and only the work
folder read-write. A project needs the run to bind a folder that it
names as the work folder, and one cache folder read-write. That is an
autumn-harvest issue. Until it ships, a project run can copy the
checkout in and out, which is slow for a large repository.

## Owner decisions

Mark answered both questions on 2026-12-06.

- **A heartbeat codes in a project with owner approval.** Each project
  has `ticks = false` by default. The owner turns it on for a project,
  on the zerg page or in the config. Then a tick may run `project_sync`,
  `project_fetch`, `run_code` in that project and `propose_branch`.
  Those are new tick writes, so the tick rule of ADR
  `a-tick-writes-its-workspace` names them for that project only. A
  tick may also open the draft PR (see the amendment below).
- **A fetch skips the reviewer under an egress policy.** zerg writes
  `[projects] egress = "registries"` only when it holds the Sprite to the
  package registries policy of Sprites 2 (zerg ADR `repos-through-zerg`).
  With that key, every fetch runs unasked, since the policy bounds the
  hosts that it can reach. Without it, every fetch goes through the
  reviewer.

## Amendment: the agent opens its draft PR

2026-12-07. Mark: "They should be able to open the PR on a heartbeat. A
PR is not a destructive action."

- **`open_pr`** opens a draft PR from a branch that `propose_branch`
  pushed, into the base branch of the project. It is `External`, so an
  attended run follows the flow rules and the reviewer as other external
  tools do.
- **A tick may call it** in a project with `ticks = true`, through
  `[tools.tick_calls]` (ADR `a-tick-calls-named-tools`). zerg writes a
  cap of 3 a day for a Coding agent. The owner can change the cap.
- **The PR is a draft, always.** The daemon sends `draft: true`, and
  zerg refuses a `POST /pulls` without it. No tool marks a PR ready,
  merges, approves or comments for the owner. The owner reviews and
  merges on GitHub.
- **The branch stays in the inbox as a record**, with its diff, the PR
  link and its state. The owner can close a PR from there.
- This supersedes the line of ADR 0042 that every patch waits for the
  owner, for a branch of a project only. `propose_patch` keeps its rule.

## Consequences

- An agent can clone, build, test and propose a branch of any
  repository that its grant reaches, in any language that the Sprite has.
- Code from a repository runs with no token, no network after the fetch,
  and no view of the daemon.
- A project costs disk on the Sprite. `project_drop` removes one, and the
  Sprite checkpoint keeps it until then.

## Amendment: the project tools as built

2026-12-07. The first step ships what works without the engine change.

- **`[projects]`** (feature `projects`, in `full`) needs `[san_mateo]
  remote`. Each project names a `[[san_mateo.integration]]`, a
  repository and a base branch. `git_url` defaults to the remote URL
  with `/git` in place of `/sm`. A project with `ticks = true` needs
  `[tools] tick_writes = "workspace"`.
- **The agent name comes from the MCP token** (`zmcp.<agent>.<mac>`), the
  same name that zerg reads for its ref guard. So the branch prefix
  always matches.
- **The model reads and edits through the daemon** until `run_code` can
  bind a checkout: `project_read` and `project_edit`, with the exact edit
  kernel of ADR 0042. A path never leaves the checkout, never names
  `.git` and never passes a link. Each git call also sets
  `core.symlinks=false`, so git makes no link in a checkout.
- **The tools and their effects**: `project_status`, `project_read` and
  `project_checks` read. `project_checks` reads the CI of a branch of
  the agent through `/sm`: the check runs of its head, the annotations of
  each failed one, and the tail of its Actions job log (zerg ADR
  `ci-wakes-its-agent`). A CI wake from zerg names it. `project_sync`, `project_edit` and `project_drop` write.
  `propose_branch` and `open_pr` are external. `propose_branch` pushes
  with force, since the branch belongs to the agent, and refuses a range
  that changes `.github/`, adds a submodule or holds a house key. It
  writes the index as a tree and checks each file that the tree changes
  from the fork point, with no cut. It reads each blob by its id. It
  also reads each earlier commit past the fork point for a house key: the
  message, the file names and the files. A push sends each commit, so a
  key that a later commit removes is refused too (issue #453). Then it
  commits that tree and pushes that commit, so a later change to the
  checkout is not pushed. The result lists at most 200 files. Before it
  commits, it refuses a topic that clashes with a branch of the remote,
  such as the topic `a/b` when the branch of `a` exists. After a push, it removes
  each local tracking ref that clashes with the branch. The remote
  accepted the push, so the remote has no such branch now. The local ref
  is old, and git cannot write the new ref while the old ref exists
  (issue #215).
- **A read may name `.github/` in upper or lower case**, for example
  `.GitHub/`. The edit kernel refuses each case of `.github`, so the read
  accepts each case. No edit writes there.
- **The tick rule** (`ticks::ProjectTicks`) refuses each project tool on
  a tick, unless the project has `ticks = true`. Then a tick may sync,
  edit, push and drop. `open_pr` still needs its cap in
  `[tools.tick_calls]`.
- **Not built yet**: `run_code` in a project, `project_fetch`, the
  toolchains, `[projects] limits` and `egress`, and the branch record in
  the inbox. They come with the engine release.

## Amendment: the base is the default branch of the repository

2026-12-26. A project with no `base` took `main`. zerg writes the project
list from its GitHub roles and names no `base`, so the first
`project_sync` of each repository with another default branch failed.

- **`project_sync` asks the remote** with `git ls-remote --symref`, and
  records the answer in `refs/remotes/origin/HEAD` of the git folder.
  `propose_branch`, `open_pr` and the checks read that ref. A renamed
  default branch needs a sync and no change of the config.
- **A `base` in the config wins.** Then no sync asks the remote.
- **zerg writes no `base`.** The remote knows its default branch, and a
  copy in the config would go stale.
- A checkout from an older `lg` has no such ref. Its base stays `main`
  until the next sync.

## Amendment: a project may open its PRs ready for review

2026-12-29. Mark: "Opening in draft status is nice, but automated codex
reviews aren't triggered until ready for review. Which means that is a step
that is reliant on me flipping it".

- **`ready_prs = true` on a project** opens each PR of the project ready for
  review. The default stays `false`: a draft. The owner sets the key, and
  the model cannot: `open_pr` takes no argument for it.
- **The key is per project**, as `unattended` is. A review bot is a setting
  of a repository.
- **`project_status` shows the key**, and the result of `open_pr` says
  whether the PR is a draft. It takes that from the answer of GitHub: zerg
  opens the PR of a coding session as that session has it, and many sessions
  share one project.
- **A rule of the repository does not hold a PR back.** The AGENTS.md of
  autumn-harvest asks for a draft only on the word of the user, and
  `open_pr` opened drafts only, so the agent asked the owner first. The
  tool now says to open the PR as it comes.
- **It changes the PRs that open after it.** No tool marks an open draft
  ready, and no tool merges.
- **The mutant gate stays.** It still refuses a branch with no gain. A PR
  may open while the gate measures, and its body says so.
- zerg checks the same switch in its proxy (zerg ADR
  `repos-through-zerg`), so a project that is off opens drafts only.

## Amendment: a project needs no proxy

2027-01-01. Without `git_url` and `git_token_env`, git reaches GitHub with
the account that the owner connected (ADR `projects-with-your-own-account`).
The git proxy of zerg stays one way to plug in.

## Amendment: code runs in the local checkout

2027-01-01. `run_code` with `project` runs in the checkout on this machine, in
the `[sandbox]` of the owner (ADR `code-runs-in-the-local-checkout`).
`project_fetch` is not built. A cargo build uses the toolchain of `[sandbox]`.
