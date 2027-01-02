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
| Update the body of an open PR with the verdict | Not built. The mutant log and `project_status` hold it. zerg lets an agent change no PR. |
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

## Amendment: a build leaves memory for the Sprite

2026-12-29. The first run on a real project Sprite gave no verdict. It
measured `autumn-harvest`, and its first build failed three times. Twice the
Sprite slowed down, answered nothing and restarted, so zerg called the job
lost. Once the Sprite of the agent paused, so zerg ended the job as
unwatched.

The build of the tests of `autumn-harvest` was measured on a cloud machine:

| Build | Most memory |
|---|---|
| Two compilers | over 11 GB; the kernel of a 16 GB machine killed one |
| One compiler, no incremental state | 7.3 GB, for the `integration` test |
| The same, with 16 codegen units | 7.4 GB |

By default a Sprite has 8 GB. The logs hold no memory number of the project Sprite, so the memory is the
probable cause of the restarts, not a proven one. The new lines in the log
of a step will prove or refute it.

- **A step ends its build before the memory runs out.** The script reads
  the free memory each second, and kills the build when less than an eighth
  is left. A restart would also end the jobs of the agent. It waits ten
  minutes at most for a quarter to be free, because a build of the agent
  can hold the rest.
- **The next step takes less.** After a step that ran out of memory, or
  that a restart ended, each later step of the run builds with one compiler
  and no incremental state, and runs one test at a time. The crates that
  are built stay. The first such step does not count as a failure. When one
  compiler is still too much three times, the run ends and says so.
- **A step that nobody polled is not a failure.** It says nothing of the
  branch, so the step runs again. After five in a row the next one ends the
  run, so a run always ends.
- **The log says how low the memory went.** Each new low is a line in the
  log of the job, and the reason of a lost step shows it.

So a Sprite of 8 GB cannot measure `autumn-harvest`: with one compiler, less
than an eighth stays free. Its run now ends with that reason, and leaves the
Sprite running. A verdict there needs a Sprite with more memory, or test
crates that are smaller.

The first steps keep two compilers, because a small project builds in half
the time and the check of the memory now guards the Sprite.

## Amendment: a restart drops the build that it cut

2026-12-30. A run on `littleguy` lost its Sprite in the middle of a build.
The next step then failed at the link: "truncated or malformed archive". The
probable cause is the restart: it cut a library that the disk did not hold
yet. Cargo looks at the time of a file and not at its bytes, so it took the
library for a good one. The run ended with "the branch does not build", and
the branch was not the cause. Each later run fails in the same way until that
library changes.

- **A build folder counts only after a step that ended.** Each step takes
  the file `whole-<arm>` away before its build. When the tool ends, the step
  waits until the disk holds the build, and writes the file again.
- **A step that does not find the file builds from nothing.** That costs one
  full build after a restart. It also repairs a folder that an older `lg`
  left damaged, so the first run after the upgrade builds from nothing too.

## Amendment: a page of the list counts bytes

2026-12-30. The list of `autumn-harvest` holds 45,117 mutants in 7.29 MB.
`lg` read it in pages of 500 lines, and an answer keeps 256 KiB. Page 35 was
265,163 bytes, so each of the three tries failed with "an answer was too
long", and the run ended as unmeasured before its first build.

- **A page is 128 KiB.** It starts at a line, and its end can cut a name.
  `lg` drops the cut name, and the next page reads it whole.
- **A name longer than a page fails the step,** so a read always ends.

## Amendment: a build that does not fit gets smaller

2026-12-30. The first logs with the memory lines came in. With one compiler,
the free memory of the project Sprite of `autumn-harvest` fell below 1 GB of
8 GB in each try, and the script ended the build. So the memory does run out
there. The
compiler was measured on a cloud machine, on the tests of the library:

| Build, one compiler | Most memory |
|---|---|
| Default features | 7.4 GB, of which 6.5 GB before it generates code |
| No default features | 3.2 GB |

Memory that goes before the code generation does not depend on a flag of the
code generation, so only less code helps. With no default features, all tests
of `autumn-harvest` pass and need no database.

- **After two steps that ran out of memory, both arms build without default
  features.** The first of the two had two compilers, and the second had one.
  Neither counts as a failure.
- **A run never mixes two builds.** Once the new arm built with its default
  features, the run keeps them.
- **A small run never says `no_gain`.** Code behind a default feature is not
  built, so each mutant there ends as missed in both arms, and a test there
  does not run. So only a mutant that an arm caught counts, and a run with no
  gain ends as unmeasured. `part_verdict` is proved in `formal/verus`.
- **A gain of a small run is weaker.** A test behind a default feature could
  catch the same mutant already. The verdict says that the run built without
  default features and did not measure code such as database code.
- **A branch whose tests are all behind a default feature stays
  unmeasured.** The test of autumn-foundation/autumn-harvest#3279 needs a
  database, so a small run does not see it.

| Option | Result |
|---|---|
| A project Sprite with 16 GB | Not chosen now. Memory is the main cost of the fleet, and Fly gives that size on request. It is the way to measure database code, and that also needs a database on the Sprite. |
| End the run as unmeasured, as before | Rejected. `autumn-harvest` then never gets a verdict. |

## Amendment: a shard runs only its own mutants

2026-12-30. `cargo mutants` 27.1.0 does not apply `examine_re` or
`exclude_re` to a mutant that deletes a field of a struct expression. So each
shard also takes all of those in its files. A shard of 8 on
`autumn-harvest` took 29.

- **Each step also passes `--in-diff`.** The tool applies that filter to each
  mutant. The script on the Sprite makes the diff from the file and the line
  of each mutant of the shard, and the names still choose among the mutants
  of one line.
- **A name with no line gives no diff.** The step then runs as before.

## Amendment: a later run remembers the build that fits

2027-01-01. Three runs in a row on one branch of `autumn-harvest` each
started with two compilers and the whole build. Each one took the memory of
the project Sprite twice before it built without default features. That cost
about 20 minutes a run, and two of the three lost the Sprite once. A lost
Sprite also ends the jobs of the agent.

- **`lg` keeps the build that fits for each project.** The next run starts
  with it.
- **It forgets after a day.** A build of the agent can be what took the
  memory, and a small build measures less. So the whole build gets another
  try.
- **A new commit still starts the measure again.** The old outcomes belong to
  other code and other tests. The log now says that a new commit superseded
  the run, and how far it was. Before, the run only went silent.
- **A build that fitted before does not "need more memory".** Both such
  failures happened while a job of the agent ran on the same Sprite. The
  reason now says that another build probably ran beside it.

## Amendment: the changed lines go first

Narrowed the same day by [ADR: A gate for the tests you
write](a-gate-for-the-tests-you-write.md): the rest of the code no longer fills
the sample, and only the written tests run.

2027-01-01. A run on `autumn-harvest` measures about 26 of the 100 mutants of
its sample before its time ends. A changed integration test names each source
file of its crate, which is 45,000 mutants there. So a random sample hardly
ever reached the code of the branch.

- **The mutants near a changed line run first.** Near is 20 lines or less,
  because the mutant that replaces a function names its first line.
- **The order in each part is still random,** and the head still fixes it. The
  rest of the code fills the sample, so a lost kill elsewhere still shows.
- **A branch that changes only tests has no such line.** Its sample stays
  random.
- **The tests of a small build run side by side again.** One test at a time was
  for a run whose tests could be what took the memory. A small build comes
  after that did not help. On 4 cores, a mutant of `autumn-harvest` that no
  test catches took 152 s, and all of it was tests. Side by side, the same
  tests take about 70 s, and no test program passed 0.9 GB.

## Amendment: only a run with no gain wakes the agent

2026-12-29. Mark: the littleguy does not need to read the verdict, because
code can do that. Code did decide the verdict already, but each run that
ended woke the agent to hear it. That is a turn of the model.

- **A gain and an unmeasured run wake nobody.** They ask nothing of the
  agent. The mutant log and `project_status` hold the verdict.
- **A run with no gain still wakes the agent.** The branch needs a new
  test, and only the model can write one.
- **Code writes the verdict into the open PR.** A PR that opens during a
  run says "still measuring". When the run ends, the runner replaces that
  line of the body with the verdict and the commit that it measured. A
  later push of the branch replaces it again. Mark chose this on
  2026-12-29, and zerg allows it for an open draft of the agent alone (zerg
  ADR `repos-through-zerg`).
- **The rest of the body stays.** A person who takes the line out keeps it
  out. A PR that is ready for review, and one that the owner opened from
  the no-gain log, keep their text. When the write fails, the mutant log
  still holds the verdict, and `lg` does not try again.
- **The bound of the list is 200,000 mutants.** A run on `littleguy` with
  the older gate failed at a bound of the bytes of the list: 12,187
  mutants were 22 MB of JSON. The gate now reads one line for each mutant,
  1.2 MB for the same list. The largest crate that was measured has 46,000
  mutants, close to the first bound of 50,000.
