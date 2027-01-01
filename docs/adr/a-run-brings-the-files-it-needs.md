# ADR: A run brings the files it needs

## Status

Accepted, 2027-01-01. It amends ADR 0008 and ADR `background-jobs`.

## Context

The engine copies each workspace file into each `run_code` call, and asks
for each one back as an output. `start_job` copies them in too. The policy
of the engine bounds a call: 64 files with the code file, 16 outputs and
1 MiB of input.

A heartbeat agent keeps its findings as workspace files. Factory, an agent
of the zerg fleet, had 835 of them on 2027-01-01. Each `run_code` call then
failed with "836 files exceed the limit of 64", even code that read no
file. The 16 outputs broke `run_code` sooner, at the 17th file. The error
named no way out, so the agent tried again. A job started and then failed in
the background.

A higher limit only moves the day of the failure. It also copies the whole
workspace in and out for a run that needs one file.

## Decision

- **A call names its files.** `run_code` and `start_job` take `workspace`,
  a list of files and folders. Only those go with the code. `[]` brings
  none.
- **A call that names nothing gets the whole workspace while it fits**, as
  before. After that, the code runs with no workspace file. The answer has a
  `note` with the reason and the way to bring files.
- **A bad list is a refusal, and nothing runs.** That is a name that matches
  nothing, or files that do not fit.
- **A file that stayed behind never changes**, unless the code writes an
  output at its path. Its absence after a run is no delete.
- **The engine decides what fits.** lg asks the policy of the engine with the
  whole request, so the two never disagree.
- The approval card says that a call sets `workspace`. A project Sprite
  refuses the key, as it refuses `files`.

The `host` and `seatbelt` backends mount no workspace for `run_code`, so
nothing changes there.

## Consequences

- An agent with many notes can run code again.
- A call still brings 16 files at most, because each one also comes back.
- The engine tool can take over this key later. lg then drops its wrapper.
