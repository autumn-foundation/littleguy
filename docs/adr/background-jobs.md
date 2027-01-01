# ADR: Background jobs

## Status

Accepted, 2026-12-09. Mark, after a Coding agent measured its sandbox:
"those limits are practically useless. We need the idea of background
work. It starts a cargo build, and then waits for it to stop."

It builds on [ADR: Coding in a project](coding-in-a-project.md). Engine
0.12, which littleguy uses, binds folders read-write (autumn-harvest
#2952). `run_code` in a project runs on its project Sprite (ADR
`a-project-runs-on-its-own-sprite`).

## Context

A Coding agent on a Sprite measured its `run_code` sandbox:

- 30 seconds of CPU time.
- 64 MiB for one file that the code writes.
- No network, which is the `[sandbox] network` key of the owner.

The first two are not rules of the engine. They are the default limits of
`SandboxPolicy::for_development()`, and littleguy gives the owner no key
to change them. The engine takes any limit from the embedder, up to the
kernel bounds: CPU time up to `u32::MAX` seconds, a wall clock up to a
year, files up to 1 PiB.

Higher limits alone do not help. A `run_code` call is one tool call of
one turn. A cargo build of a real workspace takes minutes. While it runs,
the turn blocks: the model sees nothing, a person in the chat waits, and
the tool call can hit its own deadline first.

Claude Code solves this with a background command. It starts a build,
gets an id at once, and gets told when the build stops. In the meantime
it can read files, answer the owner, or wait on purpose.

## Decision

### The owner sets the limits

- **`[sandbox.limits]`** sets the limits of each `run_code` and
  `run_script` call. `default` is what a call gets when it asks for
  nothing. `max` is the highest that a call can ask for. Each key is
  optional, and a missing key keeps the engine value:

  ```toml
  [sandbox.limits]
  default = { timeout_secs = 30, cpu_secs = 30, memory_mib = 512, file_mib = 64 }
  max = { timeout_secs = 600, cpu_secs = 2400, memory_mib = 4096, file_mib = 1024 }
  ```

  The keys are `timeout_secs`, `cpu_secs`, `memory_mib`, `file_mib`,
  `processes`, `open_files` and `output_kib`. A `default` above its `max`
  fails `lg serve` at start. So does a key outside its engine bounds,
  and the error names the key. A `max` that the owner names lowers a
  `default` that the owner leaves out.

### A job runs in the background

- **`[jobs]`** (feature `jobs`, on by default) turns jobs on. It needs
  `[sandbox]`. A job runs on the backend, the files and the network of
  `[sandbox]`, with limits of its own:

  ```toml
  [jobs]
  running = 2
  limits = { timeout_secs = 3600, cpu_secs = 14400, memory_mib = 8192, file_mib = 8192 }
  ```

  A missing key of `limits` keeps the job default: one hour, four hours
  of CPU, 4 GiB of memory, 4 GiB for one file, 1024 processes, 65,536
  open files and 1 MiB of each output stream. A job may ask for a shorter
  timeout, never a longer one.
- **`start_job`** takes what `run_code` takes: a runtime, the code,
  arguments, stdin and files. It also copies the files of the workspace
  in, as `run_code` does. It returns a job id at once. The job runs on a
  task of the daemon, outside the turn.
- **`start_job` waits where `run_code` waits.** The approval gate holds it
  under the same `[sandbox] approve` rule, and it has the same effect as
  `run_code` on the same backend. A tick may call it where a tick may
  call `run_code`.
- **`job_status`** returns one job, or every job that the daemon knows:
  its state, its runtime, how long it ran, and, once it ended, its exit
  status and the tail of stdout and stderr. Its output may hold outside
  text, so it carries `untrusted_input`.
- **`job_wait`** waits for one job to end, for at most `wait_secs`: up
  to eight minutes, one minute under the tool timeout of the engine. It
  returns what `job_status` returns. A model that has nothing else to do calls it
  in a loop. A model that has other work starts the job, does the work,
  and waits later.
- **`job_cancel`** stops a running job.
- **A job that ends books a wake.** A turn can end before its job ends.
  The end of the job then books a wake one minute ahead, with the fixed
  prompt of ADR 0023. The wake text names the job and its exit status. A
  `job_status` or `job_wait` call that sees the end first cancels that
  wake, so a model that waited is not woken again. A list cancels wakes only
  for ended jobs of the conversation that asked.
- **A running job holds the Sprite.** Each job holds a Sprite task (ADR
  0051) until it ends, so a pause never cuts a build.
- **At most `running` jobs run at once.** A `start_job` past the cap is
  refused, and the refusal names the running jobs.

```mermaid
sequenceDiagram
  participant M as model
  participant D as lg daemon
  participant S as sandbox
  M->>D: start_job (cargo build)
  D->>S: run, on a task of the daemon
  D-->>M: job id
  M->>D: project_read, answer the owner
  M->>D: job_wait (up to eight minutes)
  S-->>D: outcome
  D-->>M: exit status, output tail
  Note over D: a job that ends after the turn books a wake
```

### What a job does not do

- **A job writes no workspace file.** The engine writes the files of a
  `run_code` call back when the call ends. A job ends after its call, so
  its changes to the copied workspace are lost. A job that must keep
  files works in a project folder, once a run can bind one. On the host
  backend, a job runs in `work_dir`, and its files there stay
  ([ADR: Jobs run on the host](jobs-run-on-the-host.md)).
- **A job does not outlive the daemon.** The registry is in memory, and
  the engine kills the process when the daemon stops. After a restart,
  `job_status` does not know the old ids. The ids carry the start time of
  the daemon, so an old id never names a new job.
- **A job shows no output while it runs.** The engine returns the output
  of a run when the run ends. A live tail needs a streaming outcome from
  the engine.

## Options

| Option | Result |
|---|---|
| Raise the `run_code` limits only | Rejected alone. A long build still blocks the turn and can pass the deadline of the call. Kept as `[sandbox.limits]`. |
| A `background` flag on `run_code` | Rejected. `run_code` is the engine tool, and its outcome is a run outcome. A job id is a different answer. |
| A durable engine activity with heartbeats | Rejected for now. The turn would still block on the activity. A wake gives the same notice with no engine change. |
| Jobs in the daemon, with a wake at the end | Accepted. |

## Consequences

- An agent can run a build or a test suite for an hour, and stay
  responsive while it runs.
- The owner bounds each job, and the number of jobs, in the config.
- A job works on the code and files that it is given and the copied
  workspace. To build in a project, the model names the project, and the
  code runs on its project Sprite (ADR
  `a-project-runs-on-its-own-sprite`, and the amendment below).
- A live output tail in the sandbox and jobs that survive a restart stay
  open.

## Amendment: jobs on a project Sprite

Accepted, 2026-12-27. Mark: "need to extend the jobs tool out to project
sprites". The `harvest` agent ran `cargo test` in autumn-harvest with
`run_code` on its project Sprite. The link of the run was cut twice, each
time about 300 seconds after it opened, and a run there ends with its
link. zerg ADR `a-sprite-per-project`, amendment "jobs that outlive the
link", holds the zerg half.

- **`start_job` takes `project`.** The job runs in the work tree of that
  project, on its project Sprite, for one hour by default and four at most.
  The tools, the ids, the cap on jobs at once and the wake at the end are
  those of each other job.
- **The job needs no link.** zerg starts it apart from the call. `lg` then
  polls it, each ten seconds at most. The job holds its project Sprite with
  a task of that Sprite, and `lg` holds its own Sprite as for each job.
- **It needs no `[jobs]` and no `[sandbox]`.** An agent with a project
  Sprite gets the job tools. Without `[jobs]`, two jobs run at once, and a
  call with no `project` is refused.
- **The rules of `run_code` on a project Sprite hold.** A job there starts
  unasked, a tick needs the switch of the project, and `args`, `stdin`,
  `files` and `env` are refused.
- **A job keeps its project.** The conversations share the work tree of a
  project Sprite. So no other conversation writes there until the job
  ends, even after the turn that started it.
- **`job_status` shows the output while the job runs.** It shows the end of
  one log, which holds stdout and stderr in order. The answer names the
  log, so a later run can read all of it.
- **A failed call to zerg is not the end of a job.** A start gets three
  tries, and its key starts once. Polls go on for ten minutes without an
  answer. After that, zerg ends a job that nobody polls.
- **`run_code` on a project Sprite takes 280 seconds at most**, and 240 by
  default. A longer one is refused, and the refusal names `start_job`. A
  build without the feature `jobs` keeps the bound of one hour.

A restart of `lg` lost such a job at first. The amendment below keeps it.

| Option | Result |
|---|---|
| A longer timeout for `run_code` | Rejected. The cut is on the link, and the engine ends a tool call after nine minutes. |
| New tools for project jobs | Rejected. The model would learn two sets of tools for one idea. |
| `project` on `start_job` | Accepted. |

This needs a zerg with the ops `start`, `poll` and `stop`. An older zerg
refuses the start, and the tool returns that refusal. The tests use a fake
zerg. A real project Sprite has not run a job yet.

## Amendment: cargo runs in the background

Accepted, 2026-12-28. Mark, about a long test run: "it should never hold up
the agent", "it should be a fire and alert when its done", and "thats how
most cargo things should work . . . clippy, etc." Until then a job was a
choice of the model. It often called `run_code`, or `job_wait` in a loop,
and its turn stood still.

- **`run_code` starts a job by itself.** With `project`, a `cargo` command
  that may take minutes goes to a job on the project Sprite: `build`,
  `test`, `clippy` and each other command that is not on a short list of
  quick ones, such as `fmt` and `tree`. A run with a `timeout_secs` above 280
  goes there too, where it was refused before. Each other command runs
  directly, as before.
- **A quick end still answers at once.** `run_code` looks at the job for ten
  seconds. A build with nothing to do then answers with its exit code and
  its output. A longer one answers with the job id, and the turn goes on.
  Stop in the editor stops the turn, not a job already started, even
  during those ten seconds. List jobs with `job_status` and stop the
  right one with `job_cancel`.
- **The answer says what comes next.** While a job runs, the tools tell the
  assistant that it wakes at the end, and not to wait. `job_wait` waits one
  minute at most. That holds where a wake comes. In the main chat, an
  assistant with `[tools] plans` off gets no wake, so it keeps the wait of
  eight minutes. A side thread first got no wake either. It now hears the end
  of its own jobs
  ([ADR: A side thread can have a project Sprite of its own](a-thread-with-its-own-sprite.md)).
- **The alert always comes.** The wake at the end of a job takes no place in
  the chain of ten wakes, as the report of a side thread takes none.
  Before, the eleventh job since the last message of the owner ended in
  silence. The wake of the main chat names the project and the log.
- **A restart keeps the job.** The table `kept_jobs` holds each running job
  on a project Sprite. The next daemon follows it again under the same id,
  and holds its project for the same conversation. zerg ends a job that
  nobody polls for ten minutes, so a longer stop ends the job, and the wake
  says so.
- **A wake can still read the result after a restart.** Before booking a
  wake for a project Sprite job, the daemon saves the same bounded view
  that `job_status` returns. It keeps the last 32 such results in SQLite.
  A lookup by id needs neither a new poll nor permission to run code.
  Reading the result cancels a pending wake. If the daemon stopped before
  cleanup, it retries the keyed wake without polling the Sprite again.
  The full log stays on the Sprite. Sandbox results stay in memory.

A wake is an unattended run. In a project whose `unattended` switch is off,
the assistant can read the result and tell the owner. It changes files again
after the next message of the owner.

The check for `cargo` reads words, not the shell grammar. A `cargo` command
inside a script is not found, and then runs directly for 280 seconds at most.

| Option | Result |
|---|---|
| Tell the model in its prompt to use `start_job` | Rejected. It is the state that failed: the model had the choice. |
| Every `run_code` in a project as a job | Rejected. A job costs a start, a poll and one place of the jobs at once, and an `ls` needs none of them. |
| `cargo` and each long run as a job, with a short look first | Accepted. |
| No look, so each `cargo` run wakes the assistant | Rejected. A check of two seconds would cost a whole turn. |
