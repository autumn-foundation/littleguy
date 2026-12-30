# ADR: Code runs unasked on a throwaway box

## Status

Accepted, 2026-12-10. The owner asked for "a mode that just runs code.
Dangerous", to run littleguy as a headless coding harness in a task
container that is thrown away after one task, such as a Harbor task.

It builds on [ADR 0033: Code runs unasked until outside text](0033-code-runs-unasked-until-outside-text.md),
[ADR 0064: Code with no network runs unasked](0064-code-with-no-network-runs-unasked.md)
and [ADR: Sandbox path and env](sandbox-path-and-env.md). It follows
[ADR 0034: No arbitrary caps on model work](0034-no-arbitrary-caps-on-model-work.md)
for the output of a call.

## Context

A coding task container holds a project in a folder such as `/app`, often
owned by root. The agent must build and test the project there, many
times, with the network, and nobody watches it. When the task ends, the
container goes. The container is the boundary.

Two things stopped littleguy there:

- **Each call that read outside text waits.** ADR 0033 holds `run_code`
  once the conversation holds outside text, and ADR 0064 lifts the hold
  only for code with no network behind a private root. A coding task
  reads issue text and web pages, and needs the network. With nobody to
  approve, each such call waits until its approval times out.
- **The engine process backend cannot run there.** Engine 0.11 always
  makes a user namespace for a non-root `lg`, and it drops a root `lg` to
  `nobody`. A task container often forbids user namespaces, and `nobody`
  cannot write a root-owned `/app`. The engine also has no work folder for
  a run: each call runs in a new scratch folder and starts clean.

## Decision

**`approve = "dangerous"`.** Each `run_code` call runs at once. No call
waits for a person, no reviewer model looks at it, and outside text does
not hold it. `SandboxConfig::runs_unasked` is true for it, so the gate
takes the path of ADR 0064 (`Code::Never`) and needs no new code path. So
it gets no cargo feature of its own. It works with every backend. It keeps
the colleague rule: a call that a colleague asked for still waits for the
owner, because that rule is a proved kernel. A heartbeat tick stays
read-only and still cannot call `run_code`. `lg serve` logs a warning at
start that names the danger.

**`backend = "host"`.** littleguy runs the plan itself, as a plain process
of `lg`, on Linux and macOS, behind the `host-code` feature:

- The code runs as the user of `lg`, in `work_dir`, or in the folder that
  `lg` starts in. The files there stay between calls.
- The code gets the environment of `lg`, without each `LG_*` and
  `HARVEST_*` variable, each house key and model key that `lg` knows,
  each variable whose name ends in `_KEY`, `_APIKEY`, `_TOKEN`, `_PAT`,
  `_SECRET`, `_PASSWORD`, `_PASSWD`, `_CREDENTIALS`, `_AUTH`, `_DSN` or
  `_HEADERS`, and each variable that the config names for a secret or
  for an MCP server. `_HEADERS` covers `OTEL_EXPORTER_OTLP_HEADERS` and
  each `OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS`: the exporters of
  `[telemetry]` add them to each export, and a collector such as
  Honeycomb takes its API key there. `Config::secret_vars` lists the
  names of the config: the tokens of `[hooks]`, the bearer of
  `[chat_relay]`, the bucket keys and the fleet token of `[durability]`,
  the `key_env` of `[memory.embeddings]`, the `env` list and the
  `bearer_env` of each `[[mcp.server]]`, the bearer and the client
  secrets of `[san_mateo]`, the token of the git proxy, the bearer of
  `[telemetry]`, and the `key_env` of `[gate]`. A name of
  the config can end in anything, such as `bearer_env = "ZERG_MCP"`, so
  the ends alone would miss it. Then `PATH` (the `path` of the owner
  before the `PATH` of `lg`), `PWD`, `[sandbox.env]` and the variables of
  the call.
- The code file and the other files of the call go to a private scratch
  folder, which the call removes. `outputs` are paths in `work_dir`, read
  by the engine rules: each path once, returned or skipped with its
  reason.
- The only limit is the wall clock. The workspace forbids unsafe code, so
  no `setrlimit` runs in the child. A call ends when its main process
  exits, its wall clock runs out, or it is cancelled. Then the whole
  process group gets `SIGKILL` before littleguy reaps its leader. The
  leader keeps its PID until that point, so the kill still targets the
  group that littleguy started. The daemon and one-shot shutdown paths
  both close the live group list before they exit.
- The backend says it has the network, and it refuses a plan with no
  network, because only a namespace could take the network away.

The config refuses what the host cannot keep: `network = false`, `approve =
"local"` (it hides nothing), `files`, `read_only` and `toolchains` (the
host `PATH` already has them) and `[scripts]` (a tick would run code as
the owner). It refused `[jobs]` too, until
[ADR: Jobs run on the host](jobs-run-on-the-host.md) let a job run there
under the approval of `run_code`.

**A `run_code` tool of its own for the host.** The engine tool says that
each call starts clean in an isolated sandbox, cuts each stream to 2000
characters, and mounts the workspace. For the host backend, littleguy
gives `HostCode` instead. It keeps the name `run_code`, the input and the
engine run with its idempotency key, so the gate and the approvals hold it
as before. It says that the code runs on this machine in `work_dir`, that
files persist and that there is no isolation. It returns each stream whole
as the capture kept it, bounded only by the output limit of the call
(ADR 0034), with the exit code and the output files. It mounts no
workspace.

## Consequences

- **This is dangerous, and the docs say so.** A page that the assistant
  reads can steer it into code that runs at once, as the owner, with the
  network. The code can read the environment of `lg` through
  `/proc/<pid>/environ`, with the model keys in it. It can reach `lg.sock`
  as the same user, so the socket check of ADR 0032 counts it as the
  owner. The withheld variables only keep the keys out of the code's own
  environment. A secret under a name that no end and no config covers,
  such as the password in a `DATABASE_URL`, reaches the code. `lg` does
  not read such a variable, and the code of a task may need it. Use these
  settings only where the machine or the container is disposable.
- A call has no CPU, memory, process or file limit. A fork bomb or a full
  disk hits the container, not only the call.
- A process that leaves the process group, such as a daemon that calls
  `setsid`, outlives the call. The capture stops waiting for its pipes two
  seconds after the group dies.
- The backend checks the exit of the main process with `waitid` and
  `WNOWAIT`. So the main process stays a zombie, and its pid stays the
  group id, until the group is killed. No new process can take that pid
  in between.
- The engine may add a work folder, a run as the executor and a mode with
  no namespace to its process backend, near autumn-harvest #2952. Then the
  host backend can shrink to options of the engine backend, at a later
  upgrade.
