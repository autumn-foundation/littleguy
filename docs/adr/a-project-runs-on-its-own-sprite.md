# ADR: A project runs on its own Sprite

## Status

Accepted, 2026-12-17. Mark asked whether littleguy can take ideas from
`superfly/pi-durable-sprites`, then asked for this ADR. On the draft he
said: "this is actually beautiful. I love it. and they could have
multiple project sprites to keep code checkouts separate." He accepted
the owner decisions below as proposed. zerg ADR `a-sprite-per-project`
is the other half.

## Context

pi-durable-sprites gives each conversation of a Pi Durable agent a
Sprite of its own. The read, write, edit and bash tools of the agent run
there. The harness, its store, the model keys and the model calls stay
on the host. Its docs put it in one line: "The Sprite sees commands and
files, never the conversation or the keys."

littleguy runs the other way round. `lg serve` and its stores live on
the Sprite of the agent, and `run_code` runs beside them. ADR 0064 keeps
the code away from `lg.db`, the memory and the config with a private
root. ADR `coding-in-a-project` puts each checkout on the same disk.
That design has these costs today:

- **`run_code` in a project waits for the engine.** It needs read-write
  binds in the pivot (autumn-harvest #2952). Until then the model reads
  and edits through `project_read` and `project_edit`, and cannot build
  or test.
- **The private root needs user namespaces.** zerg ADR
  `the-sprite-is-the-sandbox` names this as an open risk. `cargo
  clippy`, `cargo fmt` and doc tests wait for `/proc` in the root
  (autumn-harvest #3082).
- **Each toolchain needs config.** `[[projects.toolchain]]` lists
  folders, variables and a cache, because rustup and cargo live under the
  home folder, outside the root. Each new language needs a preset.
- **The network is all or nothing.** `run_code` with the network sees
  the whole network of the Sprite, the model relay and zerg included.
  So a project splits into a fetch with the network and an offline
  build, and the fetch copies only the manifest files into a clean
  folder.
- **The checkouts share one disk.** Every project of an agent sits under
  `<data>/projects`, beside `lg.db`. A Rust `target` folder can take tens
  of GB there (ADR `old-builds-leave-the-disk`).

zerg already gives a Sprite of its own to work that runs untrusted code:
each site (zerg ADR `sites`) and the shared index. The machine is the
isolation there.

## Decision

Each project of an agent on a Sprites 2 fleet runs on a Sprite of its
own, its **project Sprite**. An agent with three projects has three
project Sprites. zerg makes each one, holds its token and carries every
call to it (zerg ADR `a-sprite-per-project`). `lg` keeps the stores, the
keys, the git mirror and every check. The project Sprite keeps the work
tree and runs the code.

- **A project Sprite holds nothing of the agent.** No `lg`, no store, no
  config, no model key, no MCP token and no house key. Its network is
  the package registries preset of Sprites 2. So code there runs with
  the network, and the most it can reach is its own checkout and the
  registries.
- **One checkout per Sprite.** A project Sprite holds one project. Code
  that a build of one repository runs never sees the checkout, the cache
  or the processes of another project. A poisoned build dirties only its
  own project, and a restore of that project touches no other.
- **`[projects] sprite = true` turns it on for one project.** zerg writes
  the key into the entry of each project that it made a project Sprite
  for. With it, these tools go to zerg for that project, with the MCP
  token of the agent:
  - `run_code` with `project`: the code runs as the user `sprite` in the
    project folder of that project Sprite, with the toolchains of the
    base image as they are. It needs no `[[projects.toolchain]]` and no
    private root. `[sandbox]` still governs `run_code` without
    `project`.
  - `project_read` and `project_edit`: zerg reads and writes the file on
    the project Sprite. The kernels stay in `lg`: the path rule and the
    exact edit of ADR 0042. `lg` reads the file, applies the edit and
    writes the result.
  - `project_checkpoint`, `project_checkpoints` and `project_restore`,
    which are new: a checkpoint of the project Sprite, the list of its
    checkpoints, and a restore. A restore of a project Sprite is safe,
    because it holds nothing of the agent. No tool checkpoints or
    restores the Sprite of the agent, whose restore would overwrite
    `lg.db`.

  - `project_status`: the head, the commits past the base, the pushed
    branches and the mutant gate still come from the git folder of `lg`.
    The changed files and their diff come from the project Sprite, since
    the edits live there. `lg` asks zerg for the changes against the
    commit that it last synced, as `propose_branch` does below, and
    builds the list and the diff itself against the blobs of that commit.

  `project_checks` stays as it is. With `sprite = true`, `lg` keeps no
  work tree of the project on its own disk, only the git folder.
- **Git stays in `lg`.** The daemon keeps the git folder of each project
  under `<data>/projects/.git/<name>`, as ADR `coding-in-a-project`
  says. It stays the only client of the git proxy of zerg.
  - `project_sync` fetches into that folder, then sends a git bundle of
    the branch to zerg. zerg unpacks it on the project Sprite and checks
    it out.
  - `propose_branch` asks zerg for the changed files of the work tree:
    each path that git lists as changed, new or deleted against the fork
    point, with its bytes. `lg` builds the tree from the fork point
    itself, runs every check of `propose_branch`, commits and pushes, as
    it does today. It trusts nothing of the project Sprite but those
    bytes. A list that leaves out a file only leaves out that change.
- **`project_fetch` and the two phases go.** The egress policy bounds
  each run, so one run may fetch and build. `[projects] egress` and
  `[[projects.toolchain]]` stay for a project that runs on the Sprite of
  the agent.
- **Each call carries the key of its op.** The engine gives each
  `run_code` call an idempotency key, and `lg` sends it with the call.
  zerg answers a key that ran with its recorded outcome and never starts
  it twice. So a retry after a lost answer runs nothing again.
- **A run ends with its call.** A cancel, a timeout or a lost link from
  `lg` ends the run on the project Sprite (zerg ADR
  `a-sprite-per-project`). `lg` holds its own Sprite while it waits, as
  each run does (ADR 0051).
- **The output stays whole, and a file keeps it.** A run answers its
  output as `run_code` on the host backend does, bounded only by the
  output limit of the call (ADR 0034). The project Sprite also keeps the
  whole output in `.lg/runs/<key>.log` in the project folder, and the
  result names that path, so `project_read` can page a long build log.
  Code of the repository wrote the output, so the tool carries
  `untrusted_input` (ADR 0036).
- **Each run is unasked.** A project Sprite holds nothing to steal but
  its checkout, and its network is bounded. So a run in a project with
  `sprite = true` waits for nobody and for no reviewer, also after
  outside text, as `approve = "dangerous"` on a throwaway box does. The
  colleague rule still holds: a call that a colleague asked for waits for
  the owner.
- **A heartbeat follows the switch of the project.** A tick may call each
  of these tools in a project that the owner turned on, and none in
  another (ADR `one-permission-model`). `project_restore` counts as a
  project write.
- **The tools say where they run.** The descriptions of `run_code` and
  of the project tools say this: the code runs on a Sprite of the
  project with a full shell; the files and the installed packages stay;
  a process that a run starts stops when the Sprite sleeps; the network
  reaches the package registries only; a checkpoint before a risky
  change lets the agent go back.
- **A feature builds it.** Cargo feature `project-sprite`, on by default
  (ADR 0026), builds the zerg calls and the three checkpoint tools.
  `[projects] sprite` in a build without it fails `lg serve` at start.

```mermaid
sequenceDiagram
  participant M as model
  participant D as lg daemon
  participant Z as zerg
  participant P as project Sprite
  M->>D: project_sync
  D->>Z: git fetch (MCP token)
  D->>Z: bundle of the branch
  Z->>P: unpack and check out (org token)
  M->>D: run_code project, cargo test
  D->>Z: run, key of the op
  Z->>P: exec in the project folder
  P-->>Z: output, exit code
  Z-->>D: output, exit code, log path
  M->>D: propose_branch
  D->>Z: changed files
  Z->>P: list and read the changed files
  D->>D: tree from the fork point, checks, commit
  D->>Z: git push lg/agent/topic
```

## Kernels

- `littleguy_core::project_sprite::route` picks where each project tool
  runs: on the project Sprite, on the Sprite of the agent, or nowhere
  (a project tool on a tick in a project whose switch is off). A Verus
  proof shows that a tool never runs on the project Sprite of another
  project, and that no tool reaches a project Sprite without `sprite =
  true`.
- The exact edit and the path rule of ADR 0042 stay the kernels of
  `project_read` and `project_edit`, unchanged.
- The tree checks of `propose_branch` stay as they are. Their input is
  the changed files from the project Sprite in place of the local work
  tree. The diff of `project_status` takes the same input.

## Options

| Option | Result |
|---|---|
| Wait for read-write binds in the engine (autumn-harvest #2952) | Kept for a project on the Sprite of the agent, such as on Sprites 1. |
| Run every tool of the agent on the project Sprite, as pi-durable-sprites does | Rejected. Git, the edit kernel and the checks of `propose_branch` hold the token and the rules. They stay with `lg`. |
| One project Sprite for all the projects of an agent | Rejected. Code of one repository could read or poison the checkout of another. Mark asked for checkouts kept apart. |
| A Sprite per conversation, as pi-durable-sprites does | Rejected. A project lives longer than a conversation, and its checkout and caches are the point. |
| A read-only git token on the project Sprite | Rejected for now. The bundle moves the commits with no token on the project Sprite. A token is later work if a bundle is too slow for a large repository. |
| Let the project Sprite push | Rejected. A push of `lg/<agent>/*` runs the workflows of the repository with its secrets. Only `lg` pushes, after the checks of `propose_branch`. |
| Call the Sprites API from `lg` | Rejected. It needs an org token on the Sprite of the agent. zerg holds the token (zerg ADR 0018). |
| Run pi-env, the daemon of pi-durable-sprites, on the project Sprite | Rejected. It is a second binary on the protocol of another stack. Plain exec and file calls of the Sprites API cover what `lg` needs. |
| A Sprite per project, behind zerg | Accepted. |

## Owner decisions

Mark accepted each of these as proposed on 2026-12-17.

- **On by default on Sprites 2.** Each new project on a
  Sprites 2 fleet gets a project Sprite. The Projects page of zerg has a
  switch per project to keep it on the Sprite of the agent.
- **Each run unasked.** As the Decision says. The residual risk is the
  checkout: code that outside text steers can send the source of that
  one project to a host that the registries preset allows.
- **Checkpoints and restore on a heartbeat.** Yes, under the switch of
  the project.

## Consequences

- `run_code` in a project, `cargo clippy`, `cargo fmt` and doc tests
  work on Sprites 2 without autumn-harvest #2952 or #3082.
- A new language needs no preset: the base image has it.
- A build fills the disk of its project Sprite, not the disk of
  `lg.db`, and not the disk of another project. `project_drop` asks zerg
  to destroy the project Sprite, after the owner approves (zerg ADR
  `a-sprite-per-project`).
- A change to the work tree that `propose_branch` never pushed lives only
  on the project Sprite. A destroy loses it.
- Each project call adds a round trip through zerg, and a wake of the
  project Sprite when it sleeps.
- Sprites 1 keeps ADR `coding-in-a-project` as it is.
- The tests use a fake zerg. The first real run checks the exec framing
  without a TTY, the file calls of the Sprites API and the egress policy
  of a project Sprite.

## Amendment: as built

The build follows the wire contract that littleguy and zerg share. Where
it differs from the text above, this section holds.

- **The engine waits on nothing.** The Context and the Consequences above
  say that `run_code` in a project, `cargo clippy`, `cargo fmt` and doc
  tests wait on autumn-harvest #2952 and #3082. That is wrong. Engine
  0.12, which lg uses, already binds folders read-write in the pivot
  (`FsIsolation::Pivot { read_only, read_write }`, #2952) and mounts a
  new procfs at `/proc` there (#3082). The value of a project Sprite is
  elsewhere: each checkout is apart from every other, the network is
  bounded to the package registries, no key and no store of the agent
  are on it, and its builds fill a disk of their own.
- **`run_code` keeps its name.** With a project that has a project
  Sprite, the guard wraps the tool of `[sandbox]` in
  `projects::sprite::SpriteCode`, as `HostCode` keeps the name for the
  host backend. A call with `project` naming such a project runs there
  through the `run` op, with the effect key of the call as its key. A
  call without `project` goes to the tool of `[sandbox]` as before. With
  no `[sandbox]`, `run_code` exists only for project Sprites. A call that
  names a project without `sprite = true` is refused. Binding a local
  checkout read-write through the engine pivot needs a policy for each
  call, and the runtime of the engine fixes its policy at start. So that
  is the next step of roadmap entry `coding-in-a-project`, not part of
  this build.
- **The shell mode runs on project Sprites.** `[projects] tools =
  "shell"` (ADR `the-harness-fits-the-model`) hides `project_read` and
  `project_edit`. The config takes it only when each project has
  `sprite = true`, because `run_code` reaches no other checkout. A
  refusal that would name `project_edit` names `run_code` in this mode.
- **Unasked, but under the flow rules.** The approval gate skips the code
  question for a call that names a project with a project Sprite. The
  colleague rule still holds. The tool keeps the effect `external`, since
  the code reaches the registries, so the Rule of Two still holds as it
  does for `approve = "dangerous"`. With a project Sprite, `run_code`
  carries `untrusted_input`: the output comes from code of the
  repository. A tick may run code that names a project only when that
  project is on; the grant of code outside a project does not reach it.
- **The run log is outside the work tree.** zerg keeps the whole output
  in `/home/sprite/.lg-runs/<sha256 of the key>.log`, not in `.lg/runs/`
  of the project folder, so a log never shows in `changes` or in a
  branch. The answer names that path. The contract has a `log` op that
  pages it. lg does not offer it as a tool yet: the answer keeps the last
  256 KiB of each stream, and a later run can read the log with `cat`.
- **The synced base is a ref.** The git folder of lg keeps the ref
  `refs/lg/box` at the commit that the project Sprite last checked out.
  It is the base of each `changes` call. HEAD of that folder is the
  synced commit, or the branch that lg pushed since. `propose_branch` and
  `project_status` build the tree from `refs/lg/box` and the changed
  bytes, in an index of their own (`hash-object`, `update-index
  --index-info`, `write-tree`). zerg says whether each changed file is
  executable, so a new script or a change of the bit alone keeps the mode
  of the work tree. An answer without the bit is refused. An answer of `changes` with `cut` is refused, so a branch
  never leaves out a change in silence.
- **A sync sends the new commits.** The bundle of `refs/lg/sync` starts
  after `refs/lg/box`, the commit that the project Sprite has. A project
  Sprite that lacks that commit, such as a new one, answers 400, and the
  whole history follows. The first sync sends the whole history too. A
  bundle of the whole history reads every object of the repository, which
  is slow on a busy disk.
- **A checkpoint keeps its base and its HEAD.** `project_checkpoint` keeps
  the synced commit under `refs/lg/checkpoints/<id>`, and HEAD of the git
  folder under `refs/lg/checkpoint-heads/<id>`. HEAD is the synced commit,
  or the branch that lg pushed since. `project_restore` moves
  `refs/lg/box` and HEAD back to them in one step, so the next branch does
  not revert a later sync (issue 491). For a checkpoint of an older lg,
  which kept no HEAD, HEAD moves to the synced commit.
  A checkpoint that lg did not make has no
  such ref: the restore then removes `refs/lg/box`, and the agent must
  sync with `discard` before it pushes. `project_checkpoints` only reads,
  so a tick may list in any project, as it may read.
- **`project_drop` keeps the project Sprite.** It removes the git folder
  of lg and says that the project Sprite and its unpushed changes stay
  until the owner removes it on the Projects page of zerg. lg never asks
  zerg to destroy one.
- **The route kernel runs in each tool.** `project_sprite::route` takes
  the switch of each project and whether a person watches the run (the
  named runs of the tick rule). A project write of a tick in a project
  that is off is refused in the tool too, behind the tick rule.
- **The feature is in `full`, not in `default`.** `project-sprite` needs
  `projects`, which is in `full` only, so it sits beside `mutants`.
- **Not yet checked against a real zerg and Sprite.** The tests use a
  fake zerg in the process, with real git. The first real run must check
  the NDJSON framing of `run` through a Sprite exec with no TTY, that a
  closed link ends the run, the status zerg answers for a `read` of a
  missing file or of a folder (lg then lists the folder to tell them
  apart), a bundle of a large repository within the bounds, and the
  egress policy of a project Sprite.

## Amendment: long runs are jobs

2026-12-27. The first real runs of `cargo test` lost their link after about
300 seconds. `run_code` on a project Sprite now takes 280 seconds at most,
and `start_job` takes a `project` for a longer build. Read
[ADR: Background jobs](background-jobs.md), amendment "jobs on a project
Sprite".

## Amendment: a side thread can have its own

2026-12-28. A side thread that names a project when it opens has a project
Sprite of its own there. The other conversations still share one. Read
[ADR: A side thread can have a project Sprite of its own](a-thread-with-its-own-sprite.md).
