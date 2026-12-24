# ADR 0046: Saved scripts that a tick can run

## Status

Accepted, 2026-11-23. It amends ADR 0021: a tick changes nothing except
through a script that the owner accepted.

Amended 2026-12-06 by [ADR: the owner adds a script](the-owner-adds-a-script.md):
the owner can also write an accepted script with no draft, through the
`add_script` owner request.

Amended 2026-12-15 (issue 120): a retry that runs a script again shows
in the run log. See [A retry that runs again](#a-retry-that-runs-again).

Amended 2026-12-15 (issue 202): the digest of a draft that revises a
script also covers the SHA-256 of that script. A purpose with no usage
gets a tag, so a usage cannot move into the purpose. See
[The owner accepts](#the-owner-accepts).

## Context

A tick cannot call `run_code`, and that is correct. `run_code` is `Write`
or `External` (ADR 0008), and the engine refuses both on a read-only run.
But a tick also cannot run again a program that the owner already read.
So each tick writes the same work again from nothing. On 2026-11-23 one
walk of a remote repository cost 3 fetches and about 19 000 characters
of tool results. A saved program of 40 lines would cost one call and a
few hundred characters.

Four facts shape the design:

- **The engine runs only `ReadOnly` and `Internal` tools on a tick**
  (ADR 0021, ADR 0029). A tool that must run on a tick must declare one of
  the two. The engine believes the declaration. It cannot see what a
  program does.
- **Skills split the decision from the effect** (ADR 0024). The model
  drafts, the owner accepts on the Workspace page, and the daemon writes
  the file. A patch works the same way (ADR 0042).
- **Code in the sandbox can write `memory.db` and the folders next to the
  config** (ADR 0032, autumn-harvest#2697). It cannot act as the owner on
  the socket, and it cannot write `lg.toml`.
- **A tick reads outside text.** A page that a tick read can steer the
  model. The model then chooses the arguments of a call.

The owner settled three questions on 2026-11-23:

- Acceptance lives on a new Scripts tab, not on the Skills tab. Accepting
  prose and accepting code to run are different promises.
- A script is trusted whole once the owner accepts it. It gets no list of
  capabilities. "You break it, you buy it."
- The tick rule of ADR 0021 changes, and the change is written down here,
  not discovered later.

## Decision

### The model proposes

- **`propose_script`** is `Internal`, so a tick may call it. It takes a
  name, a sandbox runtime, a description and the code. It stores a draft
  in `memory.db` (schema 11). A draft with the name of a waiting draft or
  of an accepted script revises it. At most 20 drafts wait. That bound is
  on the agent, as for skill drafts.
- **A name is one plain file name.** It has 1 to 64 bytes of `a`-`z`,
  `0`-`9` and `-`, and it does not start with `-`. So it never holds `/`,
  `.` or `\`, never names the retired folder, and never reads as a flag.
  `littleguy_core::script_name` is the kernel, and
  `formal/verus/src/script_name.rs` proves that reading.
- **A runtime is one of the sandbox**: `python3`, `node`, `bash` or `sh`.
- **`list_scripts`** names the accepted scripts and the drafts.
  **`read_script`** returns the code of a script and of its waiting draft,
  so a revision starts from the current code. Both are `ReadOnly`, and
  both carry `untrusted_input`, because a draft can hold text from a page.
- **No tool accepts, declines or retires a script.** The council (ADR
  0027) and the reviewer (ADR 0037) never accept one either.

### The owner accepts

- **The Scripts tab** of the Workspace page lists the drafts, then the
  accepted scripts. A draft shows its code, a warning that a heartbeat may
  run it, and Accept and Decline. A script shows its code, its hash and
  Retire. `lg scripts` and `lg script show|accept|decline|retire` do the
  same. `lg script accept` prints the code and asks first.
- **The owner accepts exactly what the owner read.** The digest is the
  SHA-256 of the name, the runtime, the description, the code, the usage
  and the purpose, each with its length first. An empty usage or purpose
  adds nothing. A purpose with no usage gets a tag first. The Accept press carries the digest on the page.
  The daemon recomputes it and refuses a draft that changed. Code in a run
  can write `memory.db`, so a draft can change between the read and the
  press.
- **The digest covers the script that a draft revises** (issue 202).
  When a script has the name of the draft, the digest also covers the
  SHA-256 of that script. An add, a replace or a retire of the name
  changes the digest. So an Accept never replaces a script that the owner
  did not read. The digest of a draft that revises no script is the same
  as before issue 202.
- **The owner sees each code point** (issue 119). The digest covers the
  bytes. The view must show them too. A browser turns CR LF into LF, and a
  terminal moves back on a CR. So each view of a script shows a
  `<U+XXXX>` mark for each code point that does not show. These are a
  control other than tab and line feed, a character that draws nothing
  (issue 117), and a combining mark with no base. The UI calls them
  hidden characters.
- **Each view marks them.** The Scripts tab marks the code, the
  description and the stdin of a run. The History page marks the
  arguments and the result of each tool call. `lg script show` and
  `lg script accept` mark the name, the runtime, the description and the
  code. `lg scripts` marks the name, the runtime and the description.
  `littleguy_core::code_text` is the kernel, and
  `formal/verus/src/code_text.rs` proves it.
- **A warning counts the marks.** It names each code point with its
  count, so one bidi control cannot hide among many CRs. On the tab, a
  mark has a red box. Text that only looks like a mark, such as a typed
  `<U+000D>`, has no box and no count.
- **Code shows in the order of its bytes.** Right-to-left letters are
  visible, but they can change the order of the code around them. So the
  tab shows the code and the stdin with a bidi override. A right-to-left
  word then reads from left to right. A terminal can still reorder such
  text.
- **`propose_script` does not refuse these code points.** Real code holds
  them: an emoji with a joiner or a variation selector, CR LF line ends.
  Such an emoji shows marks too, so the warning shows for it. The marks also cover
  drafts that wait now, scripts that the owner adds, and files on disk. A
  refusal covers none of these.
- **Some tricks stay open.** Homoglyphs, such as a Cyrillic `а`, show, so
  no mark covers them. The code view does not wrap, so text after many
  spaces shows only after a scroll. A copy of the code from the tab holds
  the marks, not the bytes.
- **Acceptance writes the file and pins it.** The daemon writes the code to
  `<dir>/<name>.<ext>`, with the extension of the runtime, such as
  `walk-repo.py`. It records the SHA-256 of those bytes in `memory.db`.
  An older file of the name moves to `<dir>/.retired/` first. Nothing is
  deleted. `dir` is `[scripts] dir`, or `scripts/` next to the config
  file, as for skills (ADR `folders-the-config-names`).
- **Retire** removes the row, so `run_script` refuses the name, and moves
  the file to `.retired/`.

### A tick runs it

- **`run_script` is `ReadOnly`**, so a tick may call it, with no approval
  in a conversation either. It takes a name, `args`, `stdin` and an
  optional `timeout_ms`.
- **It runs only an accepted name.** Any other name, and a file that the
  owner never accepted, is refused before the sandbox starts.
- **It verifies the pin on the bytes it runs.** It reads the file once,
  hashes those bytes, and sends those same bytes to the sandbox as the
  code. A hash that differs from the recorded one refuses the run. So no
  change lands between the check and the run.
- **Arguments are argv and stdin only.** Each item of `args` is one argv
  entry after the code file. `stdin` is the stdin. No shell string is
  built from them. A tick's web text can reach the arguments, and a shell
  string would let it reach a command. A test sends `$(touch x)` and
  `` `id`; rm -rf / `` and checks that each one arrives as one plain argv
  entry.
- **It runs on the backend of `[sandbox]`.** `[scripts]` needs a
  `[sandbox]` section, and the config load says so. `[scripts] network`
  sets the network of the scripts. It is the network of `[sandbox]` by
  default. The scripts get their own sandbox runtime at start, so
  `run_code` keeps its own network setting. Each run starts clean and
  gets no workspace and no environment of the daemon.
- **The result carries `untrusted_input`.** A script can fetch a page, so
  its output marks the conversation, as `web_fetch` does (ADR 0033, ADR
  0036).
- **Each run goes in a log** in `memory.db`: the name, the arguments, the
  stdin, the run of the assistant, the outcome and the start time. A
  refusal of an accepted name for drift goes in the log too. A retried
  call keeps one row, and the row counts each start of the sandbox. The
  log keeps the newest 500 rows, as the tick log does. The Scripts tab
  shows the newest 50 under the list.
- **The log shows the arguments as one JSON array.** The Scripts tab and
  `lg scripts` use the same text. Each argv entry is one string, so a
  space in an entry and an empty entry show. The text escapes each
  character that does not show, such as a zero-width space (issue 117).
  The tab isolates each entry, so right-to-left text does not change the
  order of the entries. A terminal can still reorder such text.

### A retry that runs again

The engine can run a tool call again after a crash. It gives the call
the same key, so the log kept one row and did not show the second run.
A script with a side effect then did it twice, and the log showed it
once (issue 120).

- **The start goes in the log first.** `run_script` writes the row
  before the sandbox starts, with the outcome
  `started, no end recorded`. The end replaces that outcome. So a run
  that stops with no end, as in a crash, still shows in the log.
- **The row counts each start of the sandbox.** Each start adds 1 to
  `runs` on the row of the key (schema 29). A refusal adds 0. The row
  shows the outcome and the start time of the newest attempt. The
  upgrade to schema 29 gives 1 to each old row that is not a refusal.
- **The views say when a call ran again.** The Scripts tab and
  `lg scripts` add `ran 2 times` when the count is more than the outcome
  shows. A refusal shows no run, so a refusal after a run shows
  `ran 1 time before`.
- **The script gets its start count.** `HARVEST_ATTEMPT` holds the count
  and `HARVEST_IDEMPOTENCY_KEY` holds the key of the call. The engine
  uses `HARVEST_ATTEMPT` for the attempts of an activity. Here it counts
  the starts of the sandbox for one call. A script with a side effect
  uses the key to do it once. `propose_script` tells the model this.

The daemon does not skip a retry. It keeps no result of a run, so it
cannot give the result again. A crash before the end also leaves no
outcome to give.

Some limits stay:

- **The count can be too high, never too low.** The sandbox can fail
  before the code starts, for example when no slot is free. That start
  counts too.
- **The row keeps the newest outcome only.** An exit code of an earlier
  attempt leaves the row. The warning for an exit code that the usage does
  not name stays, because `script_exits` keeps the code (issue 341).
- **The trim can reset a count.** The log keeps the newest 500 rows by
  number, and a retry keeps the number of its row. If 500 other rows come
  between two attempts, the row goes, and the count starts again at 1.

### The amended tick rule

ADR 0021 said that a tick changes nothing. The engine enforces that by the
effect of each tool. `write_file` is `Write`, so the engine refuses it on a
tick, and a tick loses the change. `run_script` is `ReadOnly` so that a
tick can call it. So a blessed script keeps its side effects where a
`write_file` call loses them: a file it writes in a process sandbox, a
POST it sends with the network on.

The rule is now: **a tick changes nothing except through a script that the
owner accepted.** The owner accepts that when they accept the script. The
run log on the Scripts tab makes each use of the exception visible, with
its arguments.

The progress notes of ADR 0043 stay as they are. A tick may keep its own
notes in memory. That flag grants no action outside, so it is not a
second way to change the world.

### What the hash pin protects

The pin protects against **drift** between acceptance and a later run: a
file edited by hand, a bad copy, a sync tool, a revision that did not go
through the tab. Such a file does not run, and the tab marks it as
changed.

A file that is not in the folder is **missing**, not changed. This occurs
when the owner sets a new `[scripts] dir`, because no file moves with it
(issue 118). The tab, `lg scripts` and the refusal of `run_script` name
the folder that the daemon uses. They tell the owner to move the file to
that folder or to set the old `dir` again. A missing file does not run either. The
daemon does not move files, and it does not run a file from a folder that
`memory.db` names, because code in the sandbox can write `memory.db`.

The pin does **not** protect against a hostile tick. Code in the sandbox
can write `memory.db` and the scripts folder (ADR 0032,
autumn-harvest#2697). So it can write a new file and a matching hash, and
no pin can be kept out of its reach. The real fix is a mount namespace for
each run in the engine. The pin is still worth keeping: it is cheap, and it
turns every accidental change into a refusal that the owner sees.

### Config and feature

```toml
[sandbox]
backend = "process"

[scripts]
dir = "~/notes/scripts"   # optional; scripts/ next to lg.toml by default
network = true            # optional; the [sandbox] network by default
```

The `scripts` feature holds it. It needs `sandbox`, and it is on by
default (ADR 0026). A `[scripts]` section in a build without it fails at
start and at a reload. `[scripts]` starts a sandbox runtime, so a change
applies at the next start. The image makes `scripts/` next to the config
and gives it to `lg`, as it does `skills/`, and `cargo xtask container`
checks that.

Amended 2026-11-24: Docker seeds a volume from the image only while the
volume is empty. So a volume made before this ADR had no `scripts/`, `lg`
could not make one in the config folder of root, and the first Accept
failed with "Permission denied". The `volume` service of `compose.yaml`
now runs as root before each start. It makes the folders that `lg` writes
and gives them to `lg`. `cargo xtask container` removes `scripts/` as root
and checks that the service makes it again. A failed write names the
folder, and a denied one names the fix.

```mermaid
sequenceDiagram
  participant T as tick (read-only)
  participant S as memory.db
  participant O as owner
  participant D as daemon
  participant F as scripts folder
  participant X as sandbox
  T->>D: propose_script(name, runtime, code)
  D->>S: draft
  O->>D: Accept (digest)
  D->>S: draft and script row again, compare digest
  D->>F: write <name>.<ext>, retire the old file
  D->>S: script row with SHA-256
  T->>D: run_script(name, args, stdin)
  D->>S: script row
  D->>F: read the file
  D->>D: hash the bytes, compare
  D->>S: run log row (started, runs + 1)
  D->>X: the same bytes, argv, stdin, key, run number
  X-->>D: status, stdout, stderr
  D->>S: the outcome on the same row
  D-->>T: result (untrusted_input)
```

## Consequences

- A walk that a tick repeated costs one call and a few hundred characters
  once the owner accepts it.
- A tick can now change the world, but only through code that the owner
  read and accepted, and the run log shows each such run.
- A script that writes files keeps them only in a process sandbox. A
  Firecracker run starts clean and returns no files, so there a script
  changes the world only through the network.
- A research source run (ADR 0044) runs read-only tools, so it may call
  `run_script` too. The same rule holds there.
- The owner reviews a script once, not each run. A script that does harm
  with some arguments does that harm when a page picks those arguments.
  Write a script that treats its arguments as data, as the tool does.
- A Discord or Slack notice for a new draft is later work. The tool tells
  the assistant to say that a draft waits.
- The pin becomes a real guard only with a mount namespace for each run
  (autumn-harvest#2697).
