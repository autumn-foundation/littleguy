# ADR: A test proves its kills

## Status

Accepted, 2026-12-11. Mark asked for it with idea #8, as the follow-up of
[ADR: A skill proves its gain](a-skill-proves-its-gain.md): the same
null-hypothesis gate for tests that an agent writes, measured by the
mutants that they kill. It is issue #282. It builds on
[ADR: Coding in a project](coding-in-a-project.md) and
[ADR: Sandbox toolchains](sandbox-toolchains.md). The runner needs
`run_code` in a project, so it ships with the engine release that binds a
checkout read-write (autumn-harvest issue #2952).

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
| `max_mutants` | `100` | 10 to 2,000 | The mutants of one run |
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
- The gate needs `run_code` in a project, which waits for the engine
  release with read-write binds. Until then `propose_branch` queues no
  run, and `open_pr` works as before.
