# ADR: A reflection is not lost

## Status

Accepted, 2026-12-30. Mark asked why the agents propose almost no skills.
It amends ADR 0022 and ADR 0030.

## Context

Only the reflection after a nightly pass asks an agent to draft a skill.
The telemetry of 2026-12-27 to 2026-12-29 shows 27 passes on the fleet. 14
of them led to a reflection, and one said that it sent no facts. 12 left no
trace at all. The code shows how that can happen:

- **The mark came first.** The daemon marked a pass as handled, then
  loaded the memory for the clean-up of a full block, then planned the
  reflection. An error of that load ended the look. The next look skipped
  the marked pass, so its reflection was gone. The agents log about 40
  failed ticks a day, most with "database is locked". On three passes the
  time of such a failure fits.
- **The plan was in memory only.** An upgrade between the look and the
  tick dropped the plan, and the mark stayed.
- **A new pass replaced the plan that waited.** The facts of the first
  pass then reached no reflection.
- **A failed pass was silent.** The look listed only the completed passes.

The other nine passes fit no logged error. A pass that failed looks like
that. So does a Sprite that paused before its last logs went out. The
telemetry cannot tell the two apart.

## Decision

- **The mark comes last.** The daemon marks a pass once its reflection
  ran, or once the tick log says that it had nothing to reflect on. An
  error or a restart before that changes no mark, so the next look plans
  the reflection again.
- **One reflection covers each pass that waits.** A look that finds only
  the passes of the waiting plan changes nothing. A look that finds a new
  one plans again, over all of them.
- **A pass that does not read keeps its place.** The look logs it and goes
  on with the other passes. It moves no plan, so it cannot push a waiting
  reflection back.
- **A failed pass says so.** The look also lists the failed passes. Each
  one gives one warning with its error, and one row in the tick log.

## Consequences

- A reflection can run twice, when lg stops after the tick started and
  before the mark. It costs one more model call. A lost reflection costs
  the ideas and the skills of a day.
- The look back stays 48 hours, so a pass that nothing could handle ages
  out.
- A look makes one more list of runs. It seeks the state index, so it
  reads the failed runs only.
