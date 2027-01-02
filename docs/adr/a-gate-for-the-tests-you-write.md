# ADR: A gate for the tests you write

## Status

Accepted, 2027-01-01. Mark asked for it: an agent has to meet the mutant gate
only for the tests that it writes. It narrows what
[ADR: A test proves its kills](a-test-proves-its-kills.md) and
[ADR: Mutants run in shards](mutants-run-in-shards.md) measure. The kernel of
the verdict and its proof stay as they are.

## Context

The gate took 100 random mutants of each crate that a branch touches, and ran
the whole test suite on each one, in two arms. On `autumn-harvest` that takes
about four hours, and a run ended after 26 mutants. Most of those mutants were
in code that the branch has nothing to do with.

The question of the gate is smaller: does a test that the agent wrote catch a
fault?

## Decision

- **Only the written tests run.** `littleguy_core::mutant_tests` compares each
  changed test file at the fork point and at the head. A test is added, or it
  is edited. A move, a new name or a new comment is neither. The gate passes
  those tests by name to the test binary, with `--exact`.
- **Only the binaries of those tests build.** The package and the target, such
  as `--lib`, come from the path of the file and the manifest of its crate.
- **Only the code of those tests is mutated.** A mutant is in the sample when
  its function is named in a written test, or when it is 20 lines or less from
  a changed line. Mutants that are both go first. A name that more than three
  files define, such as `new`, says nothing, so it does not count.
- **The sample is 12 mutants by default,** not 100. `max_mutants` still sets it.
- **An added test needs one arm.** The old suite does not have that test, so
  the old arm would miss each mutant. Code fills that in without a build.
- **The first kill of an added test ends the run.** The verdict is a gain.
- **An edited test needs its old version too.** Only that shows a lost kill.
  The old arm runs the edited tests alone, on the mutants that the new version
  misses. It also runs the caught ones until an added test has its gain.
- **An edited test does not have to catch more.** Most edits follow a change
  of the code. A branch that only edits tests and loses no kill ends as
  unmeasured, with a reason that says so, and nothing holds it back. A lost
  kill is still no gain.
- **A branch that writes no test has no run to do.** It ends as unmeasured.
- **A test that the build does not have is no failure.** A test behind a
  feature that the small build leaves out ends the run as unmeasured.
  When the build has only a part of the tests, a gain or a lost kill still
  counts, and no gain becomes unmeasured.

## Measured

`autumn-harvest` PR 3298 adds six unit tests and edits one. The gate picked 12
of 177 mutants, and 11 of them are in the code of the new cache that the tests
are for. On 4 cores with one compiler and no default features:

- The first build took 6.5 minutes. The list and the baseline share it.
- Each mutant then took about 100 s, and the tests took less than one second.
- The first viable mutant that ran in the code of the tests was caught.

So a run that finds a kill early takes about 10 minutes, and one whose tests
catch nothing about 27. A later push keeps the build. A project Sprite was not
measured.

## What the gate no longer catches

- A new test that only repeats an older one. The old suite does not run, so
  the gate cannot know that it catches the same fault.
- A removed test. No written test remains that could show the lost kill.
- A lost kill in code that no written test names and the branch does not
  change.
- A new test that reaches its code only through other functions, in a branch
  that does not change that code. Its run is unmeasured or measures too little.
- An ignored test. It does not run, so the gate leaves it out.
- As before, tests in an inline `mod tests`.

Code review and the CI of the repository still cover the first two.

## Options

| Option | Result |
|---|---|
| Split the sample over more Sprites | Rejected. Mark saw the costs. It makes the wrong work faster. |
| Find the code of a test by coverage | Rejected for now. It needs one more instrumented build, and that build is the cost. The names in the test and the changed lines need none. |
| Keep the old suite, on the smaller sample | Rejected. The second build and the whole suite are most of the time. |
| Build an own list of test paths from the `mod` lines | Rejected. `cargo test -- --list` gives the true paths, and its build is the build of the baseline. |
