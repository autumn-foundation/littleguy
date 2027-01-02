# ADR: A test proves its kills

## Status

Accepted, 2026-12-11. Mark asked for it with idea #8, as the follow-up of
[ADR: A skill proves its gain](a-skill-proves-its-gain.md): the same
null-hypothesis gate for tests that an agent writes, measured by the
mutants that they kill. It is issue #282. It builds on
[ADR: Coding in a project](coding-in-a-project.md) and
[ADR: Sandbox toolchains](sandbox-toolchains.md). The runner needs
`run_code` in a project. The section "As built" says where it runs.

[ADR: A gate for the tests you write](a-gate-for-the-tests-you-write.md)
narrows the sample and the suites: only the tests that the branch adds or edits
run, on the code that they are for.

## Context

A coding littleguy clones a repository into a project, edits it, pushes
a branch with `propose_branch` and opens a draft PR with `open_pr`. Its
tests pass, so nothing says that they test anything.

- @factory Round 22 (arXiv 2610.11835): agent-written tests stay in the
  tree, but they kill at most 0.4% of 60,780 mutants. A test that passes
  on the code and on every broken copy of it is a cost with no gain.
- A mutant is a copy of the code with one small fault: a flipped
  comparison, a swapped operator, a body replaced by a default value. A
  suite "kills" a mutant when at least one test fails on it.
- The null hypothesis of a branch is: "the tests of this branch catch no
  fault that the tests of the base branch miss". The gate rejects it only
  on evidence.

The skill gate measures a model with repeated trials, because a model is
noisy. A mutant run is code. The same mutant on the same tree gives the
same outcome, up to a flaky test or a time-out. So one run per mutant per
arm is a measurement, and the gate needs no `n`.

## Decision

**The gate runs on a branch that changes tests.** After `propose_branch`
pushes a branch, the daemon checks its range. When `[projects.mutants]`
is on and the range changes a test path, a mutant run queues for that
branch. A test path is a path that the toolchain names as a test:

| Toolchain | Test paths |
|---|---|
| `rust` | `tests/**`, `benches/**`, `**/tests.rs`, `**/*_tests.rs`, `**/tests/**` |

A branch that changes no test path runs no gate, and `open_pr` works as
before. Rust is the only toolchain today. The mutant tool of a toolchain
is a fixed command with an adapter for its output, so a toolchain for
another language adds a row, not a new gate.

**Two arms, the same mutants.** The daemon makes two trees from the
checkout of the branch:

- `new`: the branch head.
- `old`: the branch head, with each changed test path put back as the
  base branch has it. A test path that the branch adds is removed.

The source files are the same in both arms, so the mutant tool makes the
same mutants in each. The daemon matches the mutants of the two arms by
name (file, line, function, replacement). A mutant that only one arm has
is left out.

Tests inside a source file (an inline `mod tests`) stay as the branch has
them in both arms, so they count for neither arm. The house rule of
littleguy, mercer and zerg puts unit tests in `tests.rs`, so this limit
seldom binds.

**The mutants cover the code under test.** The run mutates:

- each source file that the branch changes, and
- the source file next to each changed unit test file (`a/b/tests.rs`
  and `a/b_tests.rs` give `a/b.rs`), and
- for a changed integration test (`tests/**` of a crate), the `src/` of
  that crate.

`max_mutants` bounds the run. Over the bound, the daemon takes a fixed
sample: the mutants sorted by the SHA-256 of the head commit and the
mutant name, then the first `max_mutants`. The same head always gives
the same sample, and a new push gives a new one.

**The mutant tool runs offline in the sandbox.** For `rust` it is
`cargo mutants --in-place` with `--baseline` on, `--no-shuffle`, the file
list and the sample. It runs as `run_code` runs in a project: the
private root, the checkout bound read-write, no network and no secrets,
with `CARGO_NET_OFFLINE=true` and the cache of `project_fetch`. The
`rust` toolchain finds `cargo-mutants` beside `cargo` in the cargo home
and binds that one file read-only. A host without it logs a warning,
and each run ends `unmeasured` with the reason "the host has no
cargo-mutants". The daemon reads `mutants.out/outcomes.json` of each arm.
Each mutant has one outcome per arm: `caught`, `missed`, `timeout` or
`unviable`.

**The verdict is a kernel with a proof.** `littleguy_core::mutant_gate`
decides from the outcomes alone. A mutant counts when both arms end it
`caught` or `missed`. For the counted mutants:

- `lost`: the old suite catches it and the new suite misses it.
- `gained`: the old suite misses it and the new suite catches it.

The verdict:

- `unmeasured` when the baseline of the `new` arm fails (the branch
  does not build, or its tests fail with no mutant), or no mutant
  counts.
- `no_gain` when `lost > 0`: the branch weakens a test.
- `no_gain` when `gained == 0`: the new tests catch no fault that the
  old tests miss. This is the null hypothesis, not rejected.
- `gain` otherwise.

When the baseline of the `old` arm fails, such as old tests that do not
build against new code, each mutant of the `old` arm counts as `missed`.
The old suite then tests nothing of the new code, and the new suite must
catch at least one mutant.

`formal/verus/src/mutant_gate.rs` proves that `gain` means `lost == 0`
and `gained > 0`, that `unmeasured` comes first, and that the counts
never overflow at the bounds of the config. Each proved function mirrors
its Rust function between the mirror markers, as for `skill_gate`.

**The survivors go back to the agent.** The verdict lists each counted
mutant that the `new` arm missed, by file, line and replacement, up to
20. `project_status` shows the verdict and the survivors of the branch.
So the agent can write a test for each one, push again, and the new head
queues a new run. A run for an old head is superseded.

**`open_pr` waits for the verdict.** On a branch with a run:

- measuring: `open_pr` refuses with "the mutant gate is measuring".
- `gain`: `open_pr` opens the draft PR, and its body states the verdict:
  the mutants counted, gained and missed.
- `unmeasured`: `open_pr` opens it, and the body states the reason. A
  draft PR is a review by the owner in any case.
- `no_gain`: `open_pr` refuses with the counts and the survivors. The
  branch goes to the no-gain log. The owner may open it from there
  with "Open anyway".

A tick follows the same rule, so a heartbeat never opens a no-gain PR.

**A no-gain log, beside the skills log.** Each finished mutant run stays
in the store with its project, branch, head, verdict, counts and
survivors. The store keeps the newest 500 finished runs and never drops
the run of a branch that is still open. A new owner request
`mutant_runs { project }` lists them, newest first, with a count of how
often the gate fired. zerg shows it on the project view of a Coding
agent (a zerg PR after this one).

**The owner sets the gate in `[projects.mutants]`:**

| Key | Default | Bound | What |
|---|---|---|---|
| `on` | `true` | | Off: no run, and `open_pr` works as before |
| `max_mutants` | `12` | 10 to 2,000 | The mutants of one run |
| `timeout_secs` | `3600` | 60 to 21,600 | The wall clock of one arm |
| `daily_runs` | `10` | 1 to 200 | The runs that may start in one day |

The section needs `[projects]`. At the daily cap a run waits for the next
day, and `project_status` says so.

## Options

| Option | Result |
|---|---|
| Score each new test alone | Rejected for now. It costs one run per test per mutant. The suite of the branch against the suite of the base answers the question of the branch. |
| Count kills of the new suite, with no `old` arm | Rejected. A branch that adds a test that catches nothing would still pass on the kills of the old tests. |
| Mutate the whole crate on each run | Rejected. A crate of littleguy has thousands of mutants, and one arm then takes hours. |
| Repeat each mutant `n` times | Rejected. The outcome of a mutant is code, not a sample. A flaky test shows as a `timeout` or a lost kill, and the owner reads it. |
| Run the gate in CI, outside the Sprite | Rejected. The repository decides its own CI, and the gate is a rule of the agent, not of the repository. |
| Reuse the skill eval tables | Rejected. A mutant run has no cases, arms of trials or model. The log is a sibling, and the panels of zerg sit side by side. |

## The open questions

**Who pays?** The Sprite. A mutant run calls no model, so it costs no
tokens. It costs CPU time on the Sprite, which Sprites 2 bills by use.
`max_mutants`, `timeout_secs` and `daily_runs` bound it. A run is
background work, so it runs inside a Sprite task (issue #289), and the
Sprite stays up until it ends.

**Rejected or surfaced?** As for skills: rejected, never hidden. The
evidence says that most agent-written tests catch nothing, so a no-gain
branch should not take a review. It stays in the log with its survivors,
and the owner may open it anyway.

## Consequences

- An arm runs the tests once per mutant, after one build. At the
  defaults a run of a small crate takes minutes, and of a large one up
  to `timeout_secs` per arm.
- A branch that only refactors code and changes no test runs no gate. A
  branch that changes code and tests is measured on the changed code.
- Inline test modules count for neither arm, and a fault that no mutant
  operator makes is not measured. Both are honest limits of the tool.
- The gate needs code to run in a project. It runs on the `host` backend
  only (see "As built"). On another backend `propose_branch` queues no
  run, and `open_pr` works as before.

## As built

The first build differs from the decision in these points.

**Where the arms run**

- **The `host` backend only.** autumn-harvest 0.11 does not bind a
  folder read-write on the `process` or `firecracker` backend. Engine
  0.12 does (#2952), but the runner still uses the `host` backend alone.
  So the runner runs `cargo mutants` only when `[sandbox]` uses the
  `host` backend. On another backend the daemon gives the project tools
  no gate: `propose_branch` queues no run, and `open_pr` works as before.
- **The host backend does not isolate the arm.** The code of the branch,
  its tests and its build scripts run as the user of `lg`, with the
  network of the host. `CARGO_NET_OFFLINE=true` stops only the fetches of
  cargo. The runner gives the arm no secret variable, but the arm can read
  what that user can read. Turn the gate on only for an agent whose
  branches you would build on that host yourself.
- **Arms in their own folders.** The daemon does not change the checkout.
  It writes each arm with `git read-tree` and `git checkout-index` into
  `<projects dir>/.mutants/<run>/new` and `old`, each with its own git
  index. It writes `old` only after the run of `new`. Each pass removes
  the `.mutants` folder before it starts and after it ends.
- **One target folder per arm.** Each arm has its own `CARGO_TARGET_DIR`.
  With one shared folder, the `old` arm reused the test binary of the
  `new` arm, and the verdict was false.

**What the arms hold**

- **The fork point, not the tip of the base.** The `old` arm puts each
  changed test path back as the fork point of the branch has it.
- **An added test file is empty in `old`.** A branch that adds
  `src/a/tests.rs` also adds `mod tests;` to `src/a.rs`. With no file,
  `old` does not build. So an added Rust test file is an empty file in
  `old`. An added file under `benches` is not in `old`, because an empty
  bench with its own `main` does not build.
- **More test paths.** `benches` in any folder makes a test path. A unit
  test file of the `src` folder of a crate, such as `src/tests.rs`, names
  `src/lib.rs` and `src/main.rs`.
- **Files in a folder only.** `cargo mutants` matches a glob with no `/`
  in each folder. So the tool config names only paths in a folder. A run
  with no such file ends `unmeasured`.

**The verdict**

- **A failed `old` baseline is `unmeasured`.** The decision counts each
  mutant as missed by the old suite. But a branch can make the old arm
  fail on purpose, for example with a source file that reads a test file
  that `old` does not have. Then each kill of the old tests would count
  as a gain. So a failed baseline of either arm ends the run
  `unmeasured`, and `open_pr` opens the PR with the reason.
- **The tool config.** The runner gives `cargo mutants --config` a file
  with `examine_globs` and one `examine_re` per sampled mutant. It reads
  `mutants.out/outcomes.json` of each arm. A reason holds at most 2,000
  characters from the end of the log.
- **A moved branch.** `open_pr` reads the branch as the checkout last
  fetched it. When the branch moved after its newest run, and its range
  still changes tests, `open_pr` refuses until the agent pushes it again.

**The store and the log**

- **The daily cap is a rolling window.** A run starts when fewer than
  `daily_runs` runs started in the last 24 hours. Each start stays in
  its own table, so a restart or a prune does not give a place back. Each
  run that waits at the cap shows the note in `project_status`.
- **Three tries.** A run that stopped before its end three times, for
  example because it stopped the daemon, ends `unmeasured`.
- **The prune.** The store keeps the newest 500 finished runs, and the
  newest run of each branch while that run opened no PR. The count of
  `no_gain` runs is kept apart, so the prune does not lower it. The log
  lists the newest 100 runs.
- **A new head does not stop an arm.** A push during a run supersedes it,
  and the runner drops its result. But the arm that runs goes on to its
  end, up to `timeout_secs`.
- **Open anyway.** The owner request `open_mutant_branch { id }` opens
  the branch of a run as a draft PR. Only the newest run of a branch
  opens, only when it ended `no_gain`, and only while the branch holds
  its head. The PR body states the verdict, the survivors and "The owner
  opened it anyway". `lg mutants` lists the log, and `lg mutants --open
  <run>` opens a branch.
- **The cargo feature `mutants`** holds the gate. A build without it has
  no runner, and `[projects.mutants]` fails `lg serve` at start.

## Amendment: the first runs with the tool

2026-12-25. Mark reported that his coding agent repeats "Mutant gate
unmeasured, host has no cargo-mutants". No Sprite had the tool, so the
gate had never measured a branch there. zerg now installs it with a setup
script (zerg ADR `a-setup-script-per-owner`). A run of the tool on a real
branch, zerg#434, showed what the runner lacked:

- **The daemon fetches the crates first.** The arms build offline. A
  project with a Sprite of its own never builds on the Sprite of the
  agent, so nothing filled the cargo cache there. The runner now runs
  `cargo fetch --locked` in the `new` arm, with the network that the
  `host` backend has. It downloads and builds nothing. When the fetch
  fails, the run goes on with the cache that the host has.
- **A late run stops its build.** `cargo mutants` starts each build in a
  process group of its own. At `timeout_secs` the backend killed only the
  group of the tool, so the build lived on and held its memory. The runner
  now stops the tool with a SIGINT before the wall clock ends, and the
  tool ends its build.
- **A late run keeps what it measured.** An arm that ran out of time
  ended the whole run `unmeasured`. On four cores a build of zerg and its
  baseline took 12 minutes, and one missed mutant took 4. So an hour holds
  about a dozen mutants of the 100 in the sample. The runner now reads the
  outcomes so far, and the `old` arm runs only the mutants that `new`
  reached.
- **A cut run never refuses for the lack of a gain.** A mutant that did
  not run could show it. So a cut run with no gain and no loss ends
  `unmeasured`, and its reason states how many mutants ran. Its counts and
  survivors stay in `project_status`. A lost kill still ends it `no_gain`.
- **A build is bounded in memory.** The build of zerg#434 held more than
  8 GB with one compiler per core. The arms build on the Sprite of the
  agent, beside `lg serve`. So an arm runs two compilers at once, and
  writes no debug info. On Linux the script asks the kernel to end the
  build first when the memory runs out, so the daemon lives on.

## Amendment: shards on the project Sprite

2026-12-28. [ADR: Mutants run in shards](mutants-run-in-shards.md) replaces
these parts of this record:

- where the arms run: on the project Sprite, never on the `host` backend of
  the agent. A project with no Sprite of its own runs no gate;
- one command per arm: a run is now a line of shards, which goes on after a
  restart;
- "`open_pr` waits for the verdict": it opens the PR while the gate
  measures, and a wake brings the verdict. `no_gain` still refuses;
- "a new head does not stop an arm": the step now stops.

The two arms, the sample, the verdict, its proof and the log stay.
