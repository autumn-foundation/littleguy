# ADR: SQL profiling

## Status

Accepted, 2026-12-06. Mark: "we should start profiling all of our sql".
zerg takes the same profile in its ADR `sql-profiling` (zerg#65).

## Context

An agent chat in zerg sat on "loading conversation" for a long time after
a deploy. Nothing in littleguy said which query was slow. Nothing checked
a query plan either. A statement that scans a whole table is fast in a
test with ten rows, and slow on a Sprite with a year of approvals, runs
and signals.

## Decision

- **Each statement reports its time.** `littleguy_stores::sql_profile`
  attaches a SQLite trace callback for `SQLITE_TRACE_PROFILE` to each
  connection: the stores, each read of the runtime database (the run log,
  the conversations, the entity state) and the San Mateo store. It records
  the time of each statement and the SQLite counters of full-scan steps,
  sorts, automatic index rows and VM steps, per statement text. Each value
  is a bound parameter, so a text holds no row. The profiler keeps 1,000
  texts at most.
- **Each call reports its wait and its hold.** A store call takes its
  caller with `#[track_caller]`. A read of the runtime database does too
  (`RuntimeFile::read`, ADR `the-owner-reads-keep-a-connection`).
- **A slow one is logged and kept.** At 50 ms or more (`LG_SLOW_QUERY_MS`)
  it logs at `warn` under the target `littleguy::sql`, with its call site.
  The last 100 stay in memory.
- **Each new statement has its plan read once.** After a call, the
  profiler runs `EXPLAIN QUERY PLAN` on each statement that it has not
  seen, on the same connection, with each parameter bound as `NULL`. A
  bare scan of a growing table, or an automatic index on one, is flagged.
  `sql_profile::growing` names the growing tables. A scan with a `LIMIT`
  and no filter or sort stops at its limit, so it passes. A statement that
  must read a whole table says why in a comment that starts `/* scan:`.
- **A flagged plan fails the tests.** It panics in a test of the stores
  crate, and with `LG_SQL_STRICT=1`, which `cargo xtask test` sets. So the
  daemon tests check the plan of each statement that they run.
- **The owner reads it.** The `sql_profile` owner request answers the
  snapshot, so zerg can show it. The `/sql` page shows it, linked from the
  manage page. The profile is memory of the process and no store, so the
  reset on the page clears it with no request.

The first run flagged forty statements. Fifteen indexes on the stores
fix the lookups by status, by owner row and by time. An index has
`IF NOT EXISTS`, so an older file gets it at its next open with no new
schema version. Four reads change:

- **The turns of a past conversation.** Each turn matched its op against
  each event of its run in a correlated subquery, and each event against
  the opening snapshot again. A long run made each page quadratic in its
  events. Now one pass reads the type, the name and the message id of
  each event of the run once, and a second read takes the one state that
  each turn shows. The engine runs each op in its own run, so those two
  reads ran once per turn: 138 statements to open a conversation of 68
  turns. Now one statement reads the events of every run of the
  conversation, and one more reads every state, by a JSON list of keys.
  `docs/sql-profiles/conversation-open-statements/` keeps the counters.
- **The open of a past conversation.** It numbered every op of the
  history by the clears before it, twice for each open: once to check the
  id and once to read the turns. So its work grew with the whole history.
  Now two bounds walk the signals from the id to the nearest clear on each
  side, and the turns are one range of `signal_seq`. The work grows with
  the conversation alone. `cargo xtask profile sql` measures it, and
  `docs/sql-profiles/conversation-open/` keeps the counters before and
  after.
- **The run log.** It sorted every run by `coalesce(started_at, 0)`. A run
  takes its row when it starts, so the row order is the start order, and
  the newest rows come first with no sort. The failed runs use the state
  index of the engine.
- **The prune of the camel logs and the empty check of an import.** The
  prune reads the id of row `keep + 1` and deletes at or below it. The
  check reads one row, not a count.

- **The journal of `memory.db`.** The held file of the stores was in the
  default rollback journal mode. Each write created a `-journal` file and
  deleted it at the commit. On a Sprite a file operation can stall: one
  `INSERT INTO memory_samples` held the connection for 180 s, and an
  approvals read waited behind it. The stores now open in WAL mode with
  `synchronous = NORMAL`, and a start on a current file writes no
  `user_version`. A test checks that a write leaves no `-journal` file and
  that a second open writes nothing. The memory sample also writes on the
  blocking pool, so a stalled write holds no runtime worker.
- **The shared tenant database.** A fleet agent keeps its stores in the
  tenant database, and each call opens its own connection
  (`connect_shared`). That connection kept the default `synchronous =
  FULL`, which syncs the WAL at each commit. On a Sprite the COMMITs of
  the fetch log, the memory samples, the council marks and the plans took
  50 ms to 1.5 s, and every store call waited behind them. The shared
  connections now use `synchronous = NORMAL`, as `memory.db` does. The
  replication still checkpoints, and a crash of the process loses no
  commit. A test checks the mode.
- **One lock for every shared call.** The shared stores still took one
  lock for each call, so the calls ran one at a time. On a Sprite at a
  start, a read of `skill_evals_meta` took 1.7 s and a `BEGIN IMMEDIATE`
  of the council marks took 1.1 s, and the calls behind them waited 2.2 s
  for the lock. A call on the shared file now opens its connection
  without that lock. WAL lets a read run beside a write, and a write
  waits for the lock of the file. A read runs in one deferred
  transaction, so it still reads one snapshot. The wait of a shared call
  counts the open of its connection. Tests check that a read does not
  wait for a write, that a read sees one snapshot, and that writes from
  many threads each land.
- **Sprite pauses.** A Sprite stops the whole machine between wakes. A
  call in flight at the stop counts the stopped minutes, so the slow log
  showed holds of 600 s and 1,800 s that stalled nothing. A thread notes
  the time each second (`sql_profile::pause`). A gap past 6 s is a pause.
  Each slow entry records how much of it was a pause, and the SQL page
  says so. Only the rest of its time makes a call slow, and only that
  counts in the totals and in the `ms` of the log. SQLite times a
  statement with the wall clock, which jumps at a wake, so the time of a
  statement stops at the time of its call.
- **A machine that is short.** A slow entry says how much of its time the
  machine waited on the disk, a core or memory (`sql_profile::pressure`,
  ADR `the-stores-keep-a-connection`). Without it, a lookup by key that
  took 282 ms looked like a slow query.
- **A bound on a hold.** A store call takes a closure that is not
  `async`, so it cannot hold the connection across an await. It can still
  block on something other than SQLite. In a test, or with
  `LG_SQL_STRICT=1`, a call that holds the connection past
  `HOLD_LIMIT` (10 s), less any pause, panics.
- **The state of the assistant.** The owner pages read it from the
  runtime database with a walk of the run's events, newest first, with
  `json_extract` on each. That took 0.3 s to 1.5 s. The daemon now keeps
  a `StateReader` with its connection, the running run and the newest
  snapshot, and walks only the events after its last read. The engine
  gains the `harvest_entity_state` projection on SQLite in
  autumn-harvest#3088. The reader takes its row since ADR
  `the-stores-keep-a-connection`.

- **The skills listing.** Each view of the goals, skills, patches and
  scripts tabs reads it. It read the vet, the accepted drafts, the eval
  run and the trials of each skill, each draft and each run alone: 211
  statements for 32 kept skills. On a tenant database each of those reads
  opened its own connection. Now `skill_listing` reads each kind once for
  every item, by a JSON list of keys, so the count does not grow with the
  library. `cargo xtask profile sql --skills 32` measures it, and
  `docs/sql-profiles/skills-listing/` keeps the counters.
- **The counts of the workspace tabs.** Each tab shows how much waits on
  the goals, skills, patches and scripts tabs. A view of any tab read those
  four listings whole for the four counts. Now the page asks for
  `tab_counts`, which the waiting counts of a hook answer give, and a view
  reads the listing of its own tab alone. `cargo xtask profile sql
  --workspace 32` measures each tab over HTTP, and
  `docs/sql-profiles/workspace-tabs/` keeps the counters.
- **The trim of the tick log.** The log keeps the newest 500 ticks, and the
  newest 500 briefs also when they are older. So after a year almost every
  old row is a brief that stays. Each tick walked those rows for one that
  is no brief, and then counted the briefs from the newest one. Now a tick
  deletes only the rows that it pushes past the newest 500, and a brief,
  which comes about once a day, reads the whole log. A trim that stepped
  through the index of the kinds read little too, but SQLite compiles a
  statement again at each call, and that longer text cost more time than
  it saved. `cargo xtask profile sql --ticks 365` measures one heartbeat,
  and `docs/sql-profiles/tick-log-trim/` keeps the counters.
- **The look at one side thread.** The page of a thread whose turn works
  asks each 2 seconds whether the turn ended. Each look read the list of
  every thread, and the page did too, for one entry. An owner archives a
  thread and never deletes one, so the list only grows. Now both ask
  `subthread_show`, which reads one row by its key. `cargo xtask profile
  sql --threads 365` measures one minute of the page, and
  `docs/sql-profiles/thread-looks/` keeps the counters.
- **The reads of the fetch log.** The Sources page took the hosts, the
  totals and the thin reasons of a window from three statements over the same
  rows, and SQLite sorted the rows to group them. Now one statement hands
  back each row of the window, and the store counts it in a map. The `fetches`
  view of `run_log` takes its counts from the same walk. A `GROUP BY host,
  thin` is one statement too, but its sort is most of the work, so it saves
  only a seventh of the instructions. `cargo xtask profile sql --logs 90`
  measures the reads, and `docs/sql-profiles/source-reads/` keeps the
  counters.
- **The last messages of the owner.** The coach and the nightly look for
  real cases of a skill read the last 150 messages that the owner wrote on
  the web, in the CLI and in zerg. The read was a find for each key prefix.
  An owner who never writes in zerg has no message with its prefix, so that
  find walked the whole kept history for nothing. A find also names the
  conversation of each clear, which this read does not need. Now one walk
  takes both prefixes, newest first, and stops at the cap. `cargo xtask
  profile sql --turns 3200` measures it in its last messages phase, and
  `docs/sql-profiles/last-messages/` keeps the counters.
- **The verdict of a reflex.** Each call that a `[[reflex]]` rule looks for
  counted every op that the reflex ever met, up to 20,000 rows, to get its
  verdict. The note that an expected call came counted them too, and used no
  verdict. An op takes three texts at most, so most of its later calls
  counted for nothing. Now the switch and the texts of the run come first,
  and `needs_verdict` says whether the count can change the act. The proof in
  `reflex_verdict` shows that each verdict gives the same act when it says
  no. `cargo xtask profile reflexes --days 365` measures ops that search the
  code, and `docs/sql-profiles/reflex-ops/` keeps the counters.
- **The marks of the council.** A daemon with a council marks the new
  proposals at each tick, which is once a second, and at each message. Then
  the tick looks for a proposal to decide. The store keeps the mark of each
  proposal for good. The look walked every mark of each kind. The marks
  listed them too, for a kind with a proposal that waits. So each quiet
  second read every past decision. Now both start from the proposals that
  wait, and look up each mark by its key. `cargo xtask profile sql
  --council 365` measures the quiet ticks and the messages, and
  `docs/sql-profiles/council-marks/` keeps the counters.
- **The nightly look for real cases.** After a reflection, the eval task
  looks for test cases of each kept skill, and starts from the messages
  whose op loaded the skill since its last look. It asked the load log once
  for each skill. A skill that no op loads never gets a look, so each night
  walked the whole log, up to 20,000 rows, once for each of those. Now one
  statement walks the log once, from the oldest of the looks, and the store
  gives each row to its skill. `cargo xtask profile sql --looks 90`
  measures one night, and `docs/sql-profiles/skill-looks/` keeps the
  counters.

## Consequences

- The profile lives in memory and starts again at each restart.
- A new table that grows with use joins `sql_profile::growing`.
- The engine opens its own connections, so its statements do not show. A
  callgrind run of `lg serve` found that the engine prepares each
  statement again on each call (18% of the instructions). That is an
  autumn-harvest change, and the engine can attach this profile then.
- The trace callback takes a lock of the profiler per statement. That is
  small next to the disk write of one statement.
