# ADR: Mutants run in shards

## Status

Accepted, 2026-12-28. Mark asked for it: the mutant gate runs in shards, on
the project Sprite, as a background job. It never holds up the agent, and it
tells the agent when it is done. It changes where
[ADR: A test proves its kills](a-test-proves-its-kills.md) runs and when
`open_pr` waits. It supersedes
[ADR: Mutants wait for the first copy](mutants-wait-for-the-first-copy.md).

## Context

The gate built both arms on the Sprite of the agent, beside `lg serve`.

- **It slowed the agent.** On `autumn-coder`, 73 of 83 store calls over 2 s
  fell in the windows of mutant runs (2026-12-28, windows inferred from the
  queue). Tasks waited about 1,300 s for the disk in 30 minutes of a run,
  and mostly under 110 s without one.
- **It gave no verdict.** Each of the 5 runs that ended there from
  2026-12-26 on was unmeasured. 3 ran past 3,600 s, and 2 had a failing
  baseline.
- **It lost its work.** One arm was one command. A restart of `lg` threw it
  away and built both arms again.
- **It held the PR.** `open_pr` refused while the run measured, so the agent
  waited for an hour or more.

A project can have a Sprite of its own (ADR
[a-project-runs-on-its-own-sprite](a-project-runs-on-its-own-sprite.md)),
and zerg can run a detached job on it. The gate used neither.

## Decision

**The arms build on the project Sprite only.** They live in
`.lg-mutants`, a folder beside the work tree, so a run sees no edit of the
agent and changes none. The builds run at the lowest priority, with two
compilers, and are the first to end when the memory runs out. The run then
gives way to the builds of the agent on the same Sprite.

**A project with no Sprite of its own runs no gate.** A run there would
slow the agent again, which is the fault that this ADR fixes. The answer of
`propose_branch` and the body of the PR say that the gate did not run, and
why. The `[sandbox]` backend no longer matters to the gate.

**A run is a line of shards.** A shard is 8 mutants. It runs in the `new`
arm, then in the `old` arm. Each step is one job of zerg with a key of its
own, and `lg` saves the outcomes after each step.

- A restart of `lg` or of zerg goes on from the step that ran. The key
  finds the job that still runs.
- A step that fails runs again. Three failures in a row end the run. Two
  failures in a row of the tests with no mutant end it as unmeasured, so
  one flaky test does not.
- A run that ends early judges the shards that ended. It never refuses a
  branch for a gain that a mutant with no outcome could show.
- The shards run one after another. The sample is in a fixed random order,
  so the first shards are a fair sample of the whole.

**Each shard runs the baseline.** A shard can reach a package that no
earlier shard tested. Without a baseline there, a test that always fails
would count as a kill.

**The bounds.** The first step of each arm builds everything, and gets
`timeout_secs`. The later steps get twice `timeout_secs` together. A run
that comes back after a restart takes no second place in `daily_runs`.

**`open_pr` never waits.** While the run waits or measures, `open_pr` opens
the draft PR, and the body says that the gate still measures. A run that
ended `no_gain` still refuses the PR, as before.

**The end wakes the agent.** A run that ends books a wake that is due now,
with the verdict and the counts. The text holds no name of a mutant,
because that name comes from the code of the branch. `project_status` shows
the survivors as outside text. The agent can then add a test and push the
branch again.

## Options

| Option | Result |
|---|---|
| Keep the gate on the Sprite of the agent for a project with no Sprite | Rejected. It is the fault above. Own Sprites are on by default for a coding agent, so few projects have none. |
| A Sprite for each shard, side by side | Rejected for now. It ends sooner, but each Sprite needs a full build of both arms first, and each one bills its memory. The shards and their keys would stay the same. |
| Keep `open_pr` waiting | Rejected. The agent stands still for a verdict that it can act on later. |
| Update the body of an open PR with the verdict | Not built. The wake and `project_status` hold it. |
| Lower the priority of the disk on the Sprite of the agent | Rejected. `ionice` had no effect in a test on a cloud machine. |

## Consequences

- A draft PR can open and then prove to have no gain. The agent hears it,
  and the owner sees "still measuring" in the body.
- The project Sprite stays awake for its run, and so does the Sprite of the
  agent, because zerg ends a job that nobody polls for 10 minutes. With the
  defaults a run takes 4 hours at most, plus the preparation. `daily_runs`
  bounds the runs of a day.
- An agent on another `[sandbox]` backend now gets the gate too, for each
  project with a Sprite of its own. `[projects.mutants] on = false` turns
  it off.
- The code of the branch runs beside the folder of the run, as the same
  user. A branch that wants to can change its own outcomes. The gate finds
  weak tests, and it is no guard against a hostile branch. The Sprite of
  the agent, with its keys, is now out of reach of that code.
- The first run on a project Sprite installs `cargo-mutants` when the
  Sprite has none, which takes some minutes.
- The build folders of both arms stay, so a later run builds less. They
  take disk space on the project Sprite.
- The runner no longer waits for the first copy of the runtime file,
  because it does not use the disk of the agent.
