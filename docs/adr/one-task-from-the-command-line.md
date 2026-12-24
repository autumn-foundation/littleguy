# ADR: One task from the command line

## Status

Accepted, 2026-12-10. The owner asked for it, to put littleguy on the
Harness Leaderboard. The leaderboard runs each task of Harbor in its own
container: it calls one shell command, then reads
`<logs>/agent/trajectory.json`.

It builds on [ADR: Code runs unasked on a throwaway box](code-runs-unasked-on-a-throwaway-box.md),
which runs the code of a task in its container, and
[ADR: A trajectory for each op](a-trajectory-for-each-op.md), which writes
that file. It keeps [ADR 0014](0014-autumn-web-app.md) and
[ADR 0035](0035-a-run-per-message-and-retention.md) as they are, and
follows [ADR 0026](0026-every-capability-is-a-feature.md) in refusing a
section that would be ignored.

## Context

littleguy runs as a daemon. `lg serve` owns the database, the socket, the
pages, the chats and a ticker, and `lg chat` asks it over the socket. A
harness that runs one task and then throws the container away has no use
for most of that. It needs one command that takes the task, works until
the task ends, prints the answer, writes the trajectory and exits with a
status that says how the task ended.

Three facts of the engine shape the command:

- **A model retry waits on a durable deadline.** The engine retries a
  model call that fails with a rate limit, an outage or a timeout, after a
  backoff of two seconds and more. In the SQLite runtime the backoff is a
  deadline in the database, so the drive returns while the op has not
  ended. `lg serve` answered then with "the op ended without an answer",
  and its ticker drove the op to its end a second later. With no ticker,
  the op would never end.
- **A drive blocks its thread.** The SQLite runtime runs each model and
  tool call with `block_in_place`, so a drive holds its thread until the
  call returns. A timer around the drive on the same task does not fire
  in that time.
- **The runtime is one writer.** It takes `<db>.lock`. A task on the
  database of a running `lg serve` would fail to open it, and a task that
  shares a database also shares its conversation.

## Decision

**`lg run <task>`** runs one task in its own process, with no daemon. `-`
reads the task from stdin. It takes the flags of `lg serve` (the model,
the config and the database) and four of its own: `--message-id`,
`--max-steps`, `--timeout` and `--trajectory` (the last one behind the
`trajectory` feature). It runs before `lg` looks for its socket, so it
needs no `HOME`. It needs no feature of its own: like `lg chat`, it is
plumbing, and it builds with no feature at all.

**The config reads as for `lg serve`**, with three differences. With no
config file and no `USER`, the owner is `lg`. With no `HOME`, there is no
default file, so the task runs on the defaults. The text of
`LG_CONFIG_TOML` is parsed in memory: `lg serve` writes it beside its
database, where a running daemon reloads it, and a task must not change it.
The folder of the config is the one that `lg serve` uses: the folder of
the config file, of the default file even before it exists, or the data
folder for the text of `LG_CONFIG_TOML`, as in `lg serve`. So a
deployment that moves from `lg serve` to `lg run` keeps its skills. The
skills folder defaults to `skills/` in that folder and the scripts folder
to `scripts/`, unless `[skills]` or `[scripts]` names one. A relative
`dir` of `[skills]`, `[scripts]` or `[projects]` starts there (ADR
`folders-the-config-names`). With no `HOME`, the defaults and the text
have no folder: no skills or scripts folder by default, and a relative
`dir` starts at the working folder. `lg run` arms no config
watcher, so it never reloads or writes the file.

**The daemon readies itself once before the op**, as the first tick and
each job of `lg serve` do. It reads the marks of outside text and of a
colleague from the transcript, so a drive before the op on a shared
`--db` keeps the rules. It puts the skills of the folder in the overlay:
only a tick or a skill request does that otherwise, and `lg run` never
ticks. It drives no run and fires no schedule. The roll to a new profile
needs no step here: each message rolls the run itself.

**The memory catches up once** (amended 2026-12-24, issue #507). A memory
that moved from `memory.db` has no vectors and no entities, so `recall`
and `explore` find nothing in it. The daemon of `lg serve` fills both in
the background, and `lg run` started neither, so a memory that only
`lg run` used stayed empty to each search. Now `lg run` links the entities
and fills the vectors that wait, one pass each, before the op. It waits at
most five seconds. A pass that needs longer, as with a slow remote
embedder, goes on beside the op and stops with the daemon. Each batch that
it wrote stays, and the next run on that `--db` goes on from there. On a
fresh database nothing waits, so the pass calls no embedder. The fresh
assistant of an editor runs the loop of `lg serve`, which has its own
upkeep.

**A section whose service `lg run` never starts is refused by name**, as a
config section of a missing feature is (ADR 0026), rather than ignored:
`[durability]`, `[hooks]`, `[chat_relay]`, `[[camel.route]]`, `[jobs]`,
`[san_mateo]` (with the `[google]` and `[api]` tools that need it) and
`[council]`, whose turns run on ticks. A refused config exits with status
2. The Discord and Slack tokens are environment variables, not sections:
`lg run` never reads them, and starts no chat. The other sections stay as
they are. `[memory]`, `[heartbeat]` and the brief act on ticks alone: the
nightly memory pass is a schedule that only a poll of the ticker fires,
and the heartbeat and the brief are armed by the ticker. `lg run` never
ticks, so none of them runs in a task. `[telemetry]` starts as in
`lg serve`.

**The database is fresh by default.** Without `--db`, the task runs on
`lg.db` in a new folder `lg-run-<pid>-<nanos>` under the temp folder, made
with mode `0700` and never one that exists. The memory, the workspace and
the house keys beside the database go there too. A guard removes the
folder at the end, after the trajectory was read, also when the task
fails. So each task starts a new conversation, never meets the lock of a
running `lg serve`, and leaves nothing behind. An explicit `--db` stays.
`LG_DB` does not apply to `lg run`: it names the database of `lg serve`,
and a shell that exports it would put each task in the conversation of
the owner. `check_free` runs first either way, as for `lg serve`.

**The model and the extras build as for `lg serve`.** One function,
`shared_extras`, builds the sandbox, the scripts and the jobs runtimes, the
MCP tools, the memory store and the side models for both commands, so the
two cannot drift. The parts that only `lg serve` starts keep their
defaults: the chats, San Mateo, camel, the tenant and the durable runtime.

**The daemon finishes each op before it answers.** `Daemon::finishing_ops`
sets a flag that only `lg run` sets. After the first drive of an op, while
no call waits for an approval and the committed state of the assistant has
not moved past the state before the op (the end of an op marks
`last_active_ms`; a failure, a new segment or a new life also count), the
daemon naps until the next wake of the runtime and drives the op again.
The nap is at most one second, so a wake far off, such as the nightly
memory pass, never holds the task, and at least ten milliseconds, so a
deadline that a drive cannot clear never spins. Then the answer comes from
the same code as before. `lg serve` keeps its behaviour: its daemon
answers after the first drive, and its ticker finishes the op. The gap of
`lg chat` that answers "no answer" while a retry waits stays, and a later
change can set the flag there too.

**The op runs on a task of its own, under `--timeout`.** The command waits
for that task, for the cap or for a signal. A task past the cap stops:
its processes die, the trajectory is written, the temp folder goes, and
the process exits with status 1 at once, because the runtime would wait
at the exit for the call that still blocks its thread. No drop runs at
that exit, so the task kills its processes itself first:

- The host backend keeps a list of the calls that run, with their process
  groups and scratch folders. `host::close` kills each group, removes
  each scratch folder and refuses each later call, so the op that still
  runs cannot start new code before the exit.
- Each other child of `lg` dies too, with the group that it leads, such
  as an MCP server or a call of the process backend. The children come
  from `/proc`.
- A child that `lg` had before the task began lives on. A wrapper can
  start a service and then become `lg` with `exec`, as
  `sh -c 'Xvfb & exec lg run ...'` does. The service is a child of `lg`,
  but the task did not start it. So `lg run` takes the children that it
  has at its very start, before any MCP server or call, by pid and start
  time (field 22 of `/proc/<pid>/stat`), and no sweep touches them. The
  start time tells such a child apart from a later process of the task
  that reuses its pid.
- The telemetry goes out last. No drop runs at that exit, so the guard of
  the exporters drops first, on a thread of its own. An export can take
  ten seconds, and a collector that does not answer must not hold the
  exit, so `lg run` waits at most five seconds for the flush, then
  leaves.

A task that returns, with an answer or a failure, sends its telemetry
within the same five seconds. A drop at the return would wait for each
export with no bound. The listener of the signals still runs then, and
nothing reads it, so `SIGINT`, `SIGTERM` and `SIGHUP` would do nothing. So the
flush runs on a thread of its own here too, and `lg run` listens for the
signals while it waits. A signal then ends the process at once, with its
status. A start that fails after the exporters started does the same.

The wall clock of a `run_code` call is a timer of `lg` itself. Without
these kills, a call that the cap cut would run on with no limit at all.

**A signal stops a task as the cap does.** `lg run` catches `SIGINT`,
`SIGTERM` and `SIGHUP` once its temp folder exists. During the start, a
signal kills the processes that started, removes the folder and exits.
During the op, it does what the cap does, trajectory included. The status
is 128 and the number of the signal, as a shell reports it: `130`, `143`
or `129`. `SIGKILL` cannot be caught: it leaves the temp folder and the
processes of the call behind.

**A process that a call detaches with `setsid` lives on.** It is no
longer in the group of the call, and no longer a child of `lg`, so no
kill above reaches it, at the end of a call or of the task. This is the
one way that a task leaves a service running for the checker that runs
after it. In a container that goes after the task, that is harmless.

**The exit status says how the op ended**, read from the state of the
assistant, because the ok flag of `lg chat` is too lax:

- `0`: the op completed with an answer, a reply whose stop is
  `completed` or none.
- `1`: no answer, an error, a dropped message, a message id that ran
  before, a call that waits for an approval (the message names the call
  and says that `lg run` cannot approve it), an early stop such as
  `steps_exhausted` (the part of the answer still goes to stdout), and
  `--timeout`. When the last turn asks for a tool, the part is the last text
  that the model wrote beside a tool round that ran. The text of the turn
  that met the cap stays out, because it can claim work that never ran. It
  is in the trajectory.
- `2`: the task could not start: a bad config, a refused section, a
  missing key, a task over the cap of one message, a database that
  another daemon holds.
- `129`, `130` or `143`: a signal stopped the task.

An answer that cannot be written to stdout, such as on a full disk, is
`1`, never a panic.

**A task fits in one message** (amended 2026-12-24, issue #578). The
engine caps the payload of a signal at 256 KiB of JSON, and the SQLite
runtime has no setting for it. `lg run` checks the task before it opens
the database, so a longer one exits with status 2 and the advice to put
the long part in a file. The daemon puts lines over the task, such as the
time. So a task just under the cap can still fail at the send, with the
same words and status 1.

**The words fit the caller** (amended 2026-12-24, issue #578). An op out
of tool rounds tells a person in a chat "Ask me to go on". `lg run` names
`--max-steps` instead, because its fresh database is gone at the end. On
a `--db` that stays, it adds that a new task there can go on.

**A cut op on a kept `--db` ends with the next task.** The op is durable,
so the next task there finishes it first, and pays its time and tokens.
That is the promise of the engine, so it stays, and the README says it.

The answer goes to stdout and the log to stderr. The last line of stderr
names the stop, the tool rounds, the tokens and the time. The stop is the
one of the op of this task. A task whose op failed, waits or never ran has
none, so the line says `failed`, `waiting`, `busy` or `duplicate`, never
the stop of an earlier task on the same `--db`. The rounds and
the tokens are the totals of the assistant, which are the totals of the
task on a fresh database.

**The trajectory is written after the op**, also after a failure or the
cap, when `--trajectory` names a file. It is the op of the message of the
task in ATIF, with the model as `<provider>:<model>`, the reasoning
effort, the message id as the session and `{"command": "lg run"}` in the
extra of the agent. The export runs on a blocking thread. An op in flight
has no state after it yet, so the exporter takes the run that a model
turn or a tool call of the newest execution names: each op ends its
execution.

**The file only ever holds the op of this task.** On a shared `--db`,
the last op of the assistant can be the op of an earlier task: a task
that meets a call that waits from an earlier op, a message id that ran
before, or an op that fails before the engine opens its segment, opens
no run of its own. So the exporter takes `Op::Message`: the last op, only
when the op signal before its run carries the message id of the task. A
task whose daemon answered before it sent the op (busy, duplicate or
dropped) skips the export. Either way, no file is written, and stderr
says why. A failed export does not change the exit status.

**`lg run` never starts** a socket, the pages or the hooks, the ticker, a
chat, a camel route, San Mateo, the config watcher, the memory health
samples, the
council or a background job. The daemon goes before the process ends, and
its runtime lock with it. The MCP servers of `[[mcp.server]]` start as in
`lg serve`. A server that runs as a child dies before `lg` exits, on
each path: `lg run` kills each child that it still has.

## Consequences

- littleguy runs as a headless coding harness with one command and one
  config file, as the README shows for Harbor.
- A model retry no longer ends a task. `lg serve` is unchanged.
- A task on the defaults never touches the files of the owner, and a task
  on `--db` continues the conversation there, one op at a time.
- The refused sections are a list to keep: a new section whose service
  runs outside an op joins it, with a test.
- A task cut by `--timeout` or a signal exits at once, and the code of
  the call that it cut dies with it. Only a process that left with
  `setsid` lives on.
- The engine could expose a way to cancel a drive, or run a call without
  `block_in_place`. Then the cap could cancel the call too.
