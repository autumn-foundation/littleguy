# Profiling under valgrind

`cargo xtask profile` runs littleguy under valgrind
([ADR: profile under valgrind](adr/profile-under-valgrind.md)). Valgrind
counts each instruction on a virtual CPU, so two runs of one build give
the same count, in the cloud and in CI alike.

## Set up

```sh
sudo apt install valgrind
cargo install gungraun-runner --version 0.20.1 --locked
```

The runner must match the `gungraun` version in `Cargo.lock`. The
command checks it and prints the install line when it does not.

## The benches

```sh
cargo xtask profile bench                          # callgrind counts
cargo xtask profile bench --tool dhat pages        # add DHAT, page benches only
cargo xtask profile bench --save-baseline main     # on main
cargo xtask profile bench --baseline main --fail-over 2
```

Each crate keeps its benches in `benches/`:

| Bench | What it measures |
|---|---|
| `littleguy-tools/benches/pages.rs` | `html::to_text`, `thin::assess` and `thin::salvage` on an article, a page of many scripts and a client-rendered page. |
| `littleguy-core/benches/kernels.rs` | The hashing embedder on a query and on an episode, `cosine`, and the parse of `lg.toml.example`. |

A bench builds its input in a setup function, so only the call counts.
Profiles land in `target/gungraun/`. Open a `callgrind.*.out` file with
`callgrind_annotate` or kcachegrind, and a `dhat.*.out` file with
`dh_view.html` from the valgrind install.

## The daemon

```sh
cargo xtask profile daemon                         # callgrind, 5 messages
cargo xtask profile daemon --tool dhat
cargo xtask profile daemon --tool memcheck --messages 3
cargo xtask profile daemon --messages 45 --idle 60  # and the idle tick
cargo xtask profile daemon --messages 45 --reads 10 # and the reads of the owner
cargo xtask profile daemon --messages 45 --pages 10 # and the chat page and its polls
cargo xtask profile daemon --messages 10 --thread 10 # and messages to a side thread
cargo xtask profile daemon --answer 1000           # and answers that stream
cargo xtask profile daemon --messages 300 --restart # only the next start
cargo xtask profile daemon --messages 45 --idle 95 --durable # and the ships to a replica
cargo xtask profile daemon --pushes 3              # an agent that edits and pushes a project
cargo xtask profile daemon --rounds 40             # one message with 40 tool rounds
cargo xtask profile daemon --messages 45 --recalls 10 # only the searches of the memory
cargo xtask profile daemon --idle 30 --skills 30   # the idle tick of an agent with skills
```

It builds `lg` in the `profiling` profile, starts `lg serve` under the
tool with the offline model and no web tools, sends the messages through
`lg chat`, and stops the daemon with SIGTERM. The results land in
`target/profile/`: with `--idle SECS` the daemon runs its one-second
tick for that long before the stop, and the callgrind summary prints the
cost of one tick. The tick count follows the wall clock, so compare the
cost of one tick, not the total. The summary also prints the cost of one
op (one message) and of the memory work of one op: the episode append
and the read of the stored episode log. It prints the cost of the model
stack of one op: the wrappers around the model, which rewrite each
request, and the offline answer. It prints the cost of the wake read of
one tick too, the cost of one read of the commit count and the reads
of one tick, and the whole cost and the wakes of the flusher of the
memory log, a thread outside each op and each tick. With `--reads N` the
owner reads the history, the rhythm, the diary and the spend N times
through `lg`, and the summary prints the cost of one read. `daemon.callgrind.txt` lists the functions by
inclusive cost, `daemon.dhat.txt` lists the allocation sites by block
count, and `daemon.memcheck.log` holds the memcheck report.

With `--pages N` a browser tab of the owner signs in, opens the chat N
times, and polls the news and the unread badge after each. An open tab
polls once a minute. The summary prints the cost of one page and of one
poll in its handler, without the middleware of autumn-web and without the
one hash of the assets that the first page takes.

With `--thread N` the owner opens a side thread and sends it N messages.
The daemon of a thread opens for a message (ADR
`a-littleguy-has-side-threads`). The summary prints the cost of one
message in the loop of the thread, and of the build of the daemon, the
profile reload and the close. A message that comes within two minutes finds
the daemon open, so the N messages share one open.

With `--answer N` a model server on a loopback port streams each answer
in N pieces, as a remote model does while it writes. `--wire` picks the
API that it speaks: `claude`, the default, `openai` or `plan`. The summary prints
the cost of the read of one piece. A client that reads slower than the
server writes takes some pieces together, so compare that line and not the
total.

With `--durable` the owner has `[durability]`, with a folder as its replica,
as each agent of zerg has one in a bucket. The build adds the `durability`
feature. The memory ships every 30 seconds, also when nothing changed, so
add `--idle`. The summary prints the cost of one ship of the memory: the
backup, then the hash and the upload. The first ship comes at a random time
in the first 30 seconds, so compare the cost of one ship, not the total.

With `--pushes N` the agent works on a project: it syncs a checkout, then
edits eight files of about 200 KB in all and pushes its branch, N times. The
project is the source of `littleguy-core` behind a git proxy on a loopback
port, and a model server calls the tools. The build adds the `projects`
feature. The summary prints the cost of one push and of its scan for the
house keys. git runs outside valgrind.

With `--rounds N` the agent reads N files of that project in one message, one
in each tool round. The summary prints the cost of the model stack, of the mask
and of the model adapter for one round. The cost of an op grows faster than its
rounds, so compare two runs with the same N.

With `--recalls N` the owner searches the memory N times after the messages,
as the `recall` tool of the assistant does. The agent has 30 skills, and the
search brings their mirror level first. A search runs on more than one
thread, so the harness dumps the counts before and after the searches, and
the profile holds only the searches. The summary prints the cost of one. One
search before the count embeds the skills.

With `--skills N` the agent keeps N skills of about 3 KB, as an agent of
zerg does. Add `--idle`: each tick looks at the skills folder, and the
summary prints the cost of one look.

With `--restart` a daemon with no valgrind takes the messages and stops,
and the tool runs only its next start. The summary then prints the cost of
that start, and how often it filled the vector index of the memory.

## Read a profile with care

- Valgrind hides CPU extensions such as SHA-NI. A hash costs far more
  instructions under valgrind than cycles on the host.
- Callgrind counts instructions, not waits. A path that waits on disk or
  on a lock looks cheap.
- DHAT and memcheck runs build `lg` without the `mimalloc` feature,
  because those tools see only the allocator of the C library (ADR
  `lg-allocates-with-mimalloc`). Their heap is not the heap that an owner
  runs. Callgrind runs build `lg` as an owner runs it.
- The daemon run includes the start. Compare two runs with the same
  number of messages.

## Findings

The first pass, 2026-12-06, on the `profiling` build.

### Fixed here

| Path | Before | After | Fix |
|---|---|---|---|
| `html::to_text`, 200 inline scripts | 2,662,425 | 650,736 (-76%) | `skip_to_end` copied the rest of the page in lower case for each skipped element. That made a page of many scripts quadratic: 50,000 scripts took minutes. It now compares each `</` in place. |
| `html::to_text`, article of 200 parts | 6,768,159 | 3,708,062 (-45%) | No `String` for each tag name and each run of text, and no buffer for each line in the fold. |
| `HashingEmbedder::vector`, an episode | 1,276,184 | 367,804 (-71%) | No lower-case copy of an ASCII word, and no joined string for a word pair: FNV-1a continues the hash of the first word. |
| `HashingEmbedder::vector`, a query | 15,210 | 6,695 (-56%) | The same. |

Each fix keeps the code before it as a test reference, and a property
test holds the new output to the old one. The embedder test compares the
bits of each float, so a stored vector keeps its meaning.

### The daemon: start and five messages

The run took 339 million instructions. Memcheck found 0 errors and 0
bytes definitely lost. DHAT counted 135,811 blocks and 41 MB allocated.

| Share | Where | Owner |
|---|---|---|
| 49% | `autumn_web::assets::plugin::PluginAssets::build_index`: SHA-256 and SHA-384 of the 2 MB of markstream assets at each start. Valgrind runs SHA-256 in software, so the host cost is far smaller. A build-time hash would remove it. | autumn-web |
| 18% | `sqlite3Prepare`: the engine prepares its statements again on each call (`visibility::list`, `load_history_sized`, `current_run`, `claim_next_ready_task_tx`). `prepare_cached` fits. | autumn-harvest-sqlite, passed to the SQL thread |
| 9% | `autumn_web::router::try_build_router_with_static_pages`, with `paths_conflict_under_matchit` at 3% and 12,000 blocks: the route conflict check at start. | autumn-web |
| 7% | `serde_json::Value` decode of workflow events and entity snapshots on replay. | autumn-harvest |

### The daemon: one message and one idle tick

The second pass, 2026-12-08, compared a run of 5 messages with a run of
45, and added 60 seconds of idle tick. One message of the offline model
costs about 54 million instructions. The engine takes 77% of it in
`sqlite::drive`: statement prepares, the replay decode of workflow
events, the SHA-256 chain of the transcript, and clones of `serde_json`
maps. Two state loads per message, before and after the op, take 11%.
Both feed the answer, so they stay.

An idle daemon spends its life in the tick. One tick cost about 9.4
million instructions, and 31% of that went to a state load for the
council marks. The marks read the state only with a council, a store
and the Rule of Two. The tick now loads it only then.

| Path | Before | After | Fix |
|---|---|---|---|
| `Daemon::tick`, after 45 messages, no council | 9,303,243 and 9,420,101 | 6,486,049 and 6,467,137 (-31%) | No state load when no mark reads it. A load decodes the whole transcript, so the cost grew with the conversation. |

### The idle tick: one drive of the assistant

The third pass, 2026-12-09, read the idle tick again. A tick polled
every run, and the poll drove the assistant one cycle. Then the tick
drove the assistant until it blocked. A cycle replays the whole history
of the run, so an idle tick replayed the conversation twice.

| Path | Before | After | Fix |
|---|---|---|---|
| `Daemon::tick`, after 5 messages | 3,682,617 | 2,254,564 (-39%) | The tick polls only when another run runs or a wake is due. Else the drive alone moves the assistant. |
| `Daemon::tick`, after 45 messages | 6,523,301 | 3,694,467 (-43%) | The same. |

### The idle tick: one lookup of the assistant's run

The fourth pass, 2026-12-10, read the idle tick again. An idle tick lists
the running runs to decide whether to poll. When only the assistant runs,
that list already holds its run. Then the drive lists the runs again to
find the same run. One list costs about 360,000 instructions.

| Path | Before | After | Fix |
|---|---|---|---|
| `Daemon::tick`, after 5 messages | 2,303,978 | 1,917,814 (-17%) | An idle tick drives the run that its poll check found. It lists the runs once, not twice. |
| `Daemon::tick`, after 45 messages | 3,692,814 | 3,340,539 (-10%) | The same. The saving is one list of the runs, so it stays flat as the conversation grows. |

### One message: the episode log

The fifth pass, 2026-12-11, ran 25, 65 and 200 messages. The idle tick
spends 90% of its cost in the engine's replay of the blocked assistant,
so this pass read the message. Each message appends one episode to the
memory log. The append read every entry of the stored log, decoded the
body of each episode, and decoded the parts into the engine's log again.
So the memory work of one message grew with the log, up to its cap of
200 episodes. The read runs on a blocking thread, so a message costs its
op plus that read.

| Path | Before | After | Fix |
|---|---|---|---|
| One message (op and log read), 25 messages | 38,225,362 | 37,412,073 (-2.1%) | The store keeps the log that it wrote last. It is the only writer of its directory, so the next change of that scope starts from it. A failed write, a clear and an import forget it. |
| One message, 65 messages | 65,347,029 | 63,251,761 (-3.2%) | The same. |
| One message, 200 messages | 88,647,329 | 82,088,181 (-7.4%) | The same. The saving grows with the log. |
| Memory work of one message, 200 messages | 7,654,306 | 1,111,656 (-85%) | The same. What is left encodes the parts to find what changed. |

### The allocator

The sixth pass, 2026-12-12, read the self cost of a run of 200 messages
by function, not by caller. The glibc allocator took 36% of all
instructions: `_int_malloc` 13.8%, `_int_free` 7.2%, `malloc` 5.2%,
`malloc_consolidate` 3.5%, `free` 2.6%, `unlink_chunk` 2.0% and
`_int_free_merge_chunk` 1.5%. DHAT counted 17 million blocks, about
85,000 for each message. Most are the `serde_json` maps of the engine's
replay and state decode. Its tcache holds 7 chunks of each size, so most
calls fall through to the bins of an arena.

| Path | Before | After | Fix |
|---|---|---|---|
| Start and 200 messages | 17,835,433,191 | 12,282,036,754 (-31.1%) | `lg` allocates with mimalloc (ADR `lg-allocates-with-mimalloc`). Each thread keeps its own free lists. |
| One message (`handle_op`), 200 messages | 84,046,580 | 57,889,166 (-31.1%) | The same. |
| One idle tick, after 200 messages | 5,062,499 | 3,218,576 (-36.4%) | The same. |

The trade is memory. The peak resident set of the daemon after 200
messages, without valgrind, grew from 72.7 MB to 110.1 MB. mimalloc keeps
the freed pages of each thread for reuse.

### The pages: the reads of the owner

The run of 2026-12-22 read the pages, which no pass before had measured.
A history, a rhythm or a diary page asks the runtime database, and so
does `lg spend`. Each read opened a new connection, and SQLite parsed the
whole schema of the engine for it, about 4.4 million instructions. The
daemon now keeps one connection for these reads (ADR
`the-owner-reads-keep-a-connection`). The numbers are the mean of
`--reads 10`, so one read of the ten still opens the connection.

| Path | Before | After |
|---|---|---|
| History read, 45 messages | 6,692,346 | 1,475,617 (-78%) |
| History read, 200 messages | 9,203,791 | 3,875,888 (-58%) |
| Rhythm read, 45 messages | 5,816,259 | 634,358 (-89%) |
| Rhythm read, 200 messages | 7,789,495 | 2,555,037 (-67%) |
| Diary read, 45 messages | 5,124,537 | 150,489 (-97%) |
| Diary read, 200 messages | 5,523,804 | 543,302 (-90%) |
| Spend read, 45 messages | 5,235,611 | 220,024 (-96%) |
| Spend read, 200 messages | 5,800,035 | 794,371 (-86%) |

`strace` counts 2,472 syscalls for 80 reads after 45 messages, down from
7,982. What is left of a history and a rhythm read walks each op of the
history, so it grows with the history.

### The pages: an open tab

The run of 2026-12-26 read the chat page and the polls of an open tab,
which repeat once a minute. Each read decoded the state of the assistant,
built the thread and hashed each turn, also when no message came since the
last read. The daemon now keeps the decoded conversation until the engine
records a new snapshot (ADR `a-page-decodes-the-conversation-once`). The
numbers are the mean of `--pages 10`, in the handler of the request.

| Path | Before | After |
|---|---|---|
| Chat page, 45 messages | 1,234,125 | 465,081 (-62%) |
| Chat page, 200 messages | 1,228,738 | 465,997 (-62%) |
| News poll, 45 messages | 1,132,751 | 362,880 (-68%) |
| News poll, 200 messages | 1,130,966 | 364,469 (-68%) |
| Badge poll, 45 messages | 549,122 | 112,205 (-80%) |
| Badge poll, 200 messages | 545,451 | 113,027 (-79%) |
| State read of one op, 45 messages | 749,483 | 535,262 (-29%) |
| State read of one op, 200 messages | 921,407 | 594,238 (-36%) |

One op falls by 1.0% to 1.6%. The window holds 80 messages, so the cost of
a page is the same after 45 and after 200 messages. What is left of a
badge poll is mostly SQL: the check of the run, the kept news and the seen
mark.

### A message to a side thread

The run of 2026-12-27 read the side threads, which no pass before had
measured. The daemon of a thread opens for a message and closes after it.
Each open sent a profile reload to the run, one more op of the engine,
also when the profile was the same. The host now keeps the profile that
the run read last, and an equal one needs no reload (ADR
`a-thread-keeps-the-profile-it-read`). The numbers are the mean of
`--messages 10 --thread N`.

| Path | Before | After |
|---|---|---|
| One message in a thread, 10 messages | 50,952,019 | 46,116,323 (-9.5%) |
| One message in a thread, 40 messages | 65,883,332 | 57,025,697 (-13.4%) |
| Its profile reload, 40 messages | 10,803,986 | 2,018 |

`strace` counts the whole daemon over 10 messages to the main chat and 40
to the thread: `fsync` falls from 1,390 to 1,078, and `pwrite64` from
33,685 to 25,154. The file of the thread is 3.7 MB after them, not 5.9 MB,
and it holds 41 runs, not 80.

What is left around the op is the open. The build of the daemon takes 19
million instructions, and 17 million of them are in `SqliteRuntime::open`:
the engine runs its schema and its migrations each time.

A second change of that day keeps the daemon open for two minutes after a
message of the owner (ADR `a-thread-stays-open-for-the-next-message`). The
messages of the harness follow at once, so they show a conversation without
long pauses.

| Path | Before | After |
|---|---|---|
| One message in a thread, 10 messages | 46,141,874 | 17,134,570 (-62.9%) |
| One message in a thread, 40 messages | 56,986,578 | 21,289,663 (-62.6%) |
| The build of its daemon, 40 messages | 18,682,365 | 890,468 |

Over 10 messages to the main chat and 40 to the thread, `fsync` falls from
1,078 to 862, `pread64` from 11,548 to 1,992, and all syscalls from 108,186
to 54,293. A new daemon also lost the transcript that the engine keeps in
memory. So the first model step of each message failed and ran again with
the whole transcript. The failure comes before the call of the model.

### The replica of a durable owner

The run of 2026-12-29 read a daemon with `[durability]`, which no pass
before had measured. Each agent of zerg is one. The memory ships as a whole
backup every 30 seconds. The engine took that backup first, and dropped it
when the memory had not changed. A ship now reads the position of the log
first, and gives the kept backup again (ADR
`an-idle-memory-takes-no-backup`). The numbers are one idle minute of the
whole daemon, two ships, between `callgrind_control -z` and `-d`.

| Path | Before | After |
|---|---|---|
| One idle minute, 45 messages | 32,623,002 | 16,258,654 (-50%) |
| One idle minute, 200 messages | 75,203,750 | 21,240,080 (-72%) |
| One idle minute, 600 messages | 180,092,724 | 34,113,940 (-81%) |

What is left of a ship is a copy of the backup and its SHA-256, which the
host runs with SHA-NI. While messages come, the ship of the runtime log is
the largest cost: 75% of the instructions of a run of 45 messages. The gzip
of its segments takes 44%, and their SHA-256 takes 29%. Both are in
autumn-web.

### A push of a project branch

The run of 2026-12-30 read an agent that writes code, which no pass before had
measured. Each push reads every byte of the changed files and looks for the
house keys. The scan compared each window of the bytes with each key. It now
looks for all the keys in one walk, and skips the bytes where no key can end
(ADR `a-key-scan-skips`). The numbers are the mean of `--pushes 3`: eight files
of 200 KB in all, and four keys.

| Path | Before | After |
|---|---|---|
| The key scan of one push | 41,344,698 | 795,503 (-98%) |
| One push | 47,905,621 | 7,443,427 (-84%) |
| The messages, per push | 111,878,085 | 71,254,542 (-36%) |

### A search of the memory

The run of 2026-12-31 read a search of the memory, which no pass before had
measured. A search reads 48 nodes to show 8, and each node of the mirrored
skills. Each came as JSON with its embedding, one number for each dimension,
and no search reads it. The store now leaves it out (ADR
`a-search-leaves-the-vectors-in-the-store`). The numbers are the mean of
`--recalls 10`, with 30 skills.

| Path | Before | After |
|---|---|---|
| One search, 45 messages | 3,595,679 | 2,351,309 (-34.6%) |
| One search, 300 messages | 3,746,955 | 2,489,618 (-33.6%) |

What is left is spread out: the strings of the nodes, and the read of the
skills folder, which each search does.

### The look at the skills folder

The run of 2027-01-01 gave the idle daemon skills, which no idle run had
before. Each tick looks at the folder, to learn whether a skill changed. The
look sorted the files by `Path`, and a compare of two paths walks each of
their parts. That sort was two thirds of the look. It now compares the bytes.
A read of a skill also split its body into lines and joined them again. It now
copies the body whole. The numbers are for 30 skills.

| Path | Before | After |
|---|---|---|
| One look at the folder | 142,841 | 56,242 (-61%) |
| One idle second of the whole daemon | 320,793 | 232,168 (-27.6%) |
| One search of the memory, 45 messages | 2,363,989 | 1,948,033 (-17.6%) |

The idle second is the mean of 20 quiet seconds, between `callgrind_control
-z` and `-d`. The tick of the harness also holds the busy ticks around the
messages, so compare its `skills look` line. What is left of a look is one
`statx` for each skill, over a quarter of the syscalls of an idle second.
