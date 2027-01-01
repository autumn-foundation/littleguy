//! The SQL profile of littleguy (ADR sql-profiling).
//!
//! Each connection of the stores, of the reads of the runtime database
//! and of the San Mateo store reports each statement that it finishes: its time and the SQLite counters of
//! full-scan steps, sorts and automatic indexes. Each store call reports
//! how long it waited for the connection and how long it held it, under
//! the file and line of its caller. The profiler keeps the totals of each
//! statement and each call site, and the last slow ones. It logs each
//! slow one at `warn`.
//!
//! littleguy asks SQLite for the query plan of each new statement once. A
//! plan that scans a growing table in full, such as the signals of the
//! engine or the approvals, is flagged on the SQL page. In a test it
//! panics, so the test suite fails on a query that a growing table makes
//! slow.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::panic::Location;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use std::time::{Duration, Instant};

use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::{Connection, StatementStatus};

pub mod pause;
pub mod pressure;

/// The connections that report to the profiler.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DbName {
    /// The stores of littleguy: memory, approvals, plans and the logs.
    Stores,
    /// The reads of the runtime database of the engine: the run log, the
    /// conversations and the entity state.
    Runtime,
    /// The San Mateo store of the OAuth connections.
    OAuth,
}

impl DbName {
    /// Each database, in the order that a page lists them.
    pub const ALL: [Self; 3] = [Self::Stores, Self::Runtime, Self::OAuth];

    /// The name of the database.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stores => "stores",
            Self::Runtime => "runtime",
            Self::OAuth => "oauth",
        }
    }
}

impl std::fmt::Display for DbName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The variable that sets the slow threshold, in milliseconds.
pub const SLOW_VAR: &str = "LG_SLOW_QUERY_MS";

/// The variable that makes a slow plan panic outside the tests of this
/// crate. `cargo xtask test` sets it, so the tests of the daemon check the
/// plans of the statements that they run.
pub const STRICT_VAR: &str = "LG_SQL_STRICT";

/// Whether a slow plan panics: in a test of this crate, or with
/// [`STRICT_VAR`] set to `1`.
fn strict() -> bool {
    static STRICT: LazyLock<bool> =
        LazyLock::new(|| std::env::var(STRICT_VAR).is_ok_and(|value| value == "1"));
    cfg!(test) || *STRICT
}

/// The slow threshold when [`SLOW_VAR`] is unset.
pub const DEFAULT_SLOW: Duration = Duration::from_millis(50);

/// The slow threshold that the value of [`SLOW_VAR`] sets: whole
/// milliseconds, or [`DEFAULT_SLOW`] when it is unset or empty.
///
/// # Errors
///
/// Returns an error when the value is not a whole number.
pub fn slow_of(value: Option<&str>) -> Result<Duration, String> {
    let Some(text) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(DEFAULT_SLOW);
    };
    text.parse::<u64>()
        .map(Duration::from_millis)
        .map_err(|_| format!("{SLOW_VAR} must be whole milliseconds, not `{text}`"))
}

/// The slow statements and calls that the profiler keeps.
pub const RECENT_SLOW: usize = 100;

/// The distinct statements that the profiler keeps. Each statement of
/// zerg is a constant text with placeholders, so the count stays small.
/// A text past the limit counts under [`OTHER`].
pub const MAX_STATEMENTS: usize = 1000;

/// The key of the statements past [`MAX_STATEMENTS`].
pub const OTHER: &str = "(other statements)";

/// The tables of each database that grow with use. A statement never
/// scans one of them in full.
#[must_use]
pub const fn growing(db: DbName) -> &'static [&'static str] {
    match db {
        DbName::Stores => &[
            "memory_edits",
            "approvals",
            "ideas",
            "idea_notes",
            "goals",
            "goal_notes",
            "skill_drafts",
            "tick_log",
            "fetch_log",
            "gate_log",
            "reflex_log",
            "tick_calls",
            "council_log",
            "patches",
            "script_drafts",
            "script_runs",
            "wakes",
            "camel_replies",
            "camel_runs",
            "prompt_runs",
            "prompt_trials",
            "prompt_trial_usage",
            "held_entries",
            "episode_marks",
            "fact_checks",
            "fact_ends",
        ],
        DbName::Runtime => &[
            "harvest_executions",
            "harvest_events",
            "harvest_signals",
            "harvest_timers",
            "harvest_task_queue",
        ],
        DbName::OAuth => &[],
    }
}

/// The counters of SQLite for one run of a statement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Counters {
    /// The steps of a full table scan.
    pub fullscan_steps: u64,
    /// The sorts.
    pub sorts: u64,
    /// The rows put in an automatic index. Any is a missing index.
    pub autoindex_rows: u64,
    /// The steps of the virtual machine: the work of the statement.
    pub vm_steps: u64,
}

impl Counters {
    /// The counters of the last run alone, when `self` sums the runs of
    /// one prepared statement and `before` summed the runs before it.
    #[must_use]
    pub const fn since(self, before: Self) -> Self {
        Self {
            fullscan_steps: self.fullscan_steps.saturating_sub(before.fullscan_steps),
            sorts: self.sorts.saturating_sub(before.sorts),
            autoindex_rows: self.autoindex_rows.saturating_sub(before.autoindex_rows),
            vm_steps: self.vm_steps.saturating_sub(before.vm_steps),
        }
    }

    const fn add(&mut self, other: Self) {
        self.fullscan_steps = self.fullscan_steps.saturating_add(other.fullscan_steps);
        self.sorts = self.sorts.saturating_add(other.sorts);
        self.autoindex_rows = self.autoindex_rows.saturating_add(other.autoindex_rows);
        self.vm_steps = self.vm_steps.saturating_add(other.vm_steps);
    }
}

/// The query plan of one statement.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    /// The detail lines of `EXPLAIN QUERY PLAN`.
    Lines(Vec<String>),
    /// The plan could not be read.
    Failed(String),
}

/// What a plan shows that can make a statement slow.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlanFlags {
    /// The growing tables that the statement scans in full.
    pub scans: Vec<String>,
    /// The statement sorts in a temporary tree.
    pub temp_sort: bool,
    /// SQLite builds an automatic index, so an index is missing.
    pub auto_index: bool,
}

impl PlanFlags {
    /// Whether the plan shows nothing to fix.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.scans.is_empty() && !self.auto_index
    }
}

/// The totals of one statement.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StatementStat {
    /// Its database.
    pub db: DbName,
    /// Its text, with its whitespace collapsed.
    pub sql: String,
    /// Its runs.
    pub runs: u64,
    /// The time of all its runs.
    pub total: Duration,
    /// The time of its slowest run.
    pub max: Duration,
    /// The counters of all its runs.
    pub counters: Counters,
    /// Its plan, once zerg read it.
    pub plan: Option<Plan>,
    /// What the plan shows.
    pub flags: PlanFlags,
}

impl StatementStat {
    /// The mean time of a run.
    #[must_use]
    pub fn mean(&self) -> Duration {
        mean(self.total, self.runs)
    }
}

/// The totals of the store calls of one call site.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SiteStat {
    /// Its database.
    pub db: DbName,
    /// The file and line of the caller.
    pub site: String,
    /// Its calls.
    pub calls: u64,
    /// The time that its calls held the connection.
    pub held: Duration,
    /// The longest hold of one call.
    pub max_held: Duration,
    /// The longest wait of one call for the connection.
    pub max_wait: Duration,
}

impl SiteStat {
    /// The mean time that a call held the connection.
    #[must_use]
    pub fn mean_held(&self) -> Duration {
        mean(self.held, self.calls)
    }
}

/// The totals of the connection of one database.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DbStat {
    /// The store calls.
    pub calls: u64,
    /// The time that calls waited for the connection.
    pub waited: Duration,
    /// The longest wait.
    pub max_wait: Duration,
    /// The time that calls held the connection.
    pub held: Duration,
    /// The longest hold.
    pub max_held: Duration,
}

impl DbStat {
    /// The mean wait of a call.
    #[must_use]
    pub fn mean_wait(&self) -> Duration {
        mean(self.waited, self.calls)
    }

    /// The mean hold of a call.
    #[must_use]
    pub fn mean_held(&self) -> Duration {
        mean(self.held, self.calls)
    }
}

/// What was slow.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlowKind {
    /// One statement, with its text.
    Statement(String),
    /// One store call, which held the connection.
    Call,
    /// One store call, which waited for the connection.
    Wait,
    /// One drive of the engine, which met a busy runtime file. It waited
    /// for the write lock this long, then failed. Then the drive ran again
    /// (ADR `a-busy-runtime-drives-again`).
    Busy,
    /// One ship of the replicator that checkpointed the runtime WAL. The
    /// checkpoint holds the write lock of the file for part of the ship, so
    /// the time is an upper bound of that hold.
    Checkpoint,
}

/// One slow statement or call.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Slow {
    /// When it ended, in epoch milliseconds.
    pub at_ms: i64,
    /// Its database.
    pub db: DbName,
    /// What was slow.
    pub kind: SlowKind,
    /// How long it took.
    pub took: Duration,
    /// The call site of the store call, when one was known.
    pub site: Option<String>,
    /// How much of `took` the whole process stood still, as a Sprite does
    /// between two wakes. Such time is not a stall ([`pause`]). The rest of
    /// `took` alone decides whether a call or a statement is slow.
    #[serde(default, skip_serializing_if = "Duration::is_zero")]
    pub paused: Duration,
    /// How much of `took` the machine was short of a core, the disk or
    /// memory ([`pressure`]).
    #[serde(default, skip_serializing_if = "pressure::Stall::is_zero")]
    pub stall: pressure::Stall,
}

/// A copy of the totals, for the SQL page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    /// The slow threshold.
    pub slow: Duration,
    /// When the totals started, in epoch milliseconds.
    pub since_ms: i64,
    /// The connection of each database, in the order of [`DbName::ALL`].
    pub dbs: Vec<(DbName, DbStat)>,
    /// Each statement, the most total time first.
    pub statements: Vec<StatementStat>,
    /// Each call site, the most held time first.
    pub sites: Vec<SiteStat>,
    /// The slow statements and calls, the last first.
    pub slow_list: Vec<Slow>,
}

/// The mutable totals.
#[derive(Debug, Default)]
struct Book {
    since_ms: i64,
    statements: HashMap<(DbName, String), StatementStat>,
    sites: HashMap<(DbName, &'static str, u32), SiteStat>,
    dbs: HashMap<DbName, DbStat>,
    slow: VecDeque<Slow>,
    /// The run count and the summed counters of each prepared statement,
    /// by [`statement_key`]. SQLite sums the counters of a statement over
    /// its runs, so a statement that runs again reports the difference.
    sums: HashMap<usize, (u64, Counters)>,
    /// The new statements of each database whose plan zerg has not read.
    unplanned: HashMap<DbName, Vec<String>>,
}

impl Book {
    fn push_slow(&mut self, slow: Slow) {
        if self.slow.len() == RECENT_SLOW {
            self.slow.pop_back();
        }
        self.slow.push_front(slow);
    }
}

thread_local! {
    /// The call site of the store call that runs on this thread.
    static SITE: std::cell::Cell<Option<&'static Location<'static>>> =
        const { std::cell::Cell::new(None) };
    /// When that call got its connection.
    static STARTED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The profiler. One serves the whole process ([`global`]).
#[derive(Debug)]
pub struct Profiler {
    book: Mutex<Book>,
    slow_us: AtomicU64,
    watch: Mutex<pause::Watch>,
    /// The recent pressure counts of the kernel.
    pressure: Mutex<pressure::Samples>,
    /// The busy drives since the start. A reset does not clear it.
    busy: AtomicU64,
}

/// The profiler of the process. A thread notes the time for its
/// [`pause::Watch`].
static GLOBAL: LazyLock<Arc<Profiler>> = LazyLock::new(|| {
    let profiler = Arc::new(Profiler::new(DEFAULT_SLOW));
    let watched = Arc::downgrade(&profiler);
    let spawned = std::thread::Builder::new()
        .name(String::from("lg-pause-watch"))
        .spawn(move || {
            while let Some(profiler) = watched.upgrade() {
                profiler.note_time(Instant::now());
                profiler.note_pressure();
                drop(profiler);
                std::thread::sleep(pause::TICK);
            }
        });
    if let Err(error) = spawned {
        // The profile works without the watch. A slow call then does not
        // say whether the process paused.
        tracing::warn!(target: "littleguy::sql", %error, "the pause watch did not start");
    }
    profiler
});

/// Fails a test whose store call at `site` held the connection of `db`
/// past [`HOLD_LIMIT`], less the `paused` time.
///
/// A store call takes a closure that is not `async`, so it cannot hold the
/// connection across an await. It can still block on something other
/// than SQLite, and every other call of the stores waits behind it.
///
/// # Panics
///
/// In a test, or with [`STRICT_VAR`] set to `1`, it panics on such a hold.
#[track_caller]
pub fn check_hold(db: DbName, site: &Location<'_>, held: Duration, paused: Duration) {
    let stalled = held.saturating_sub(paused);
    assert!(
        !strict() || stalled <= HOLD_LIMIT,
        "the {db} call at {} held the connection for {} ms. A store call runs \
         SQL only, and every other call waits for it (ADR sql-profiling).",
        short_site(site),
        stalled.as_millis(),
    );
}

/// The longest that a store call may hold its connection in a test, or
/// with [`STRICT_VAR`] set.
///
/// The time that the process stood still does not count. The busy timeout of a write is 5 s, so a longer hold is a
/// call that blocks on something other than SQLite.
pub const HOLD_LIMIT: Duration = Duration::from_secs(10);

/// The profiler of the process. Each store of littleguy reports to it.
#[must_use]
pub fn global() -> &'static Arc<Profiler> {
    &GLOBAL
}

/// The time now, in epoch milliseconds.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The mean of `runs` runs that took `total`.
fn mean(total: Duration, runs: u64) -> Duration {
    if runs == 0 {
        return Duration::ZERO;
    }
    let micros = u64::try_from(total.as_micros()).unwrap_or(u64::MAX);
    Duration::from_micros(micros / runs)
}

/// `sql` with each run of whitespace as one space.
#[must_use]
pub fn collapse(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `sql` reads or writes rows, so that it has a query plan.
fn has_plan(sql: &str) -> bool {
    let first = sql
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(
        first.as_str(),
        "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "WITH" | "REPLACE"
    )
}

/// The value of one status counter.
fn status(stmt: &rusqlite::trace::StmtRef<'_>, counter: StatementStatus) -> u64 {
    u64::try_from(stmt.get_status(counter)).unwrap_or_default()
}

impl Profiler {
    /// A profiler with the slow threshold `slow`.
    #[must_use]
    pub fn new(slow: Duration) -> Self {
        let profiler = Self {
            book: Mutex::new(Book::default()),
            slow_us: AtomicU64::new(0),
            watch: Mutex::new(pause::Watch::new(Instant::now())),
            pressure: Mutex::default(),
            busy: AtomicU64::new(0),
        };
        profiler.set_slow(slow);
        profiler.reset();
        profiler
    }

    fn book(&self) -> std::sync::MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes the time `now` for the pause watch. The watch thread of
    /// [`global`] calls it each [`pause::TICK`].
    pub fn note_time(&self, now: Instant) {
        self.watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .note(now);
    }

    /// Notes the pressure counts of the kernel now, when it keeps them.
    fn note_pressure(&self) {
        if let Some(stall) = pressure::Stall::now() {
            self.pressure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .note(Instant::now(), stall);
        }
    }

    /// How much of the `took` before `end` the machine was short of a
    /// resource. It reads the counts again, so the span up to now counts.
    /// Only a slow entry asks.
    fn stalled_before(&self, end: Instant, took: Duration) -> pressure::Stall {
        self.note_pressure();
        end.checked_sub(took)
            .map_or_else(pressure::Stall::default, |start| {
                self.pressure
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .within(start, end)
            })
    }

    /// How much of the `took` before `end` the process stood still.
    fn paused_before(&self, end: Instant, took: Duration) -> Duration {
        end.checked_sub(took)
            .map_or(Duration::ZERO, |start| self.paused_within(start, end))
    }

    /// How much of the span from `start` to `end` the process stood still.
    #[must_use]
    pub fn paused_within(&self, start: Instant, end: Instant) -> Duration {
        self.watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .paused_within(start, end)
    }

    /// Sets the slow threshold.
    pub fn set_slow(&self, slow: Duration) {
        let micros = u64::try_from(slow.as_micros()).unwrap_or(u64::MAX);
        self.slow_us.store(micros, Ordering::Relaxed);
    }

    /// How many busy drives the process noted since it started. The slow
    /// list keeps only the last [`RECENT_SLOW`], and a reset clears it.
    /// This count only grows.
    #[must_use]
    pub fn busy_drives(&self) -> u64 {
        self.busy.load(Ordering::Relaxed)
    }

    /// The slow threshold.
    #[must_use]
    pub fn slow(&self) -> Duration {
        Duration::from_micros(self.slow_us.load(Ordering::Relaxed))
    }

    /// Clears the totals. The plans of the known statements stay known.
    pub fn reset(&self) {
        let mut book = self.book();
        book.since_ms = now_ms();
        for stat in book.statements.values_mut() {
            stat.runs = 0;
            stat.total = Duration::ZERO;
            stat.max = Duration::ZERO;
            stat.counters = Counters::default();
        }
        book.sites.clear();
        book.dbs.clear();
        book.slow.clear();
    }

    /// Reports each statement that `conn` finishes to this profiler,
    /// under `db`.
    ///
    /// # Errors
    ///
    /// Returns an error when SQLite refuses the trace callback.
    pub fn attach(self: &Arc<Self>, conn: &mut Connection, db: DbName) -> rusqlite::Result<()> {
        let profiler = Arc::clone(self);
        conn.trace_v2(
            TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |event: TraceEvent<'_>| {
                if let TraceEvent::Profile(stmt, took) = event {
                    let sums = Counters {
                        fullscan_steps: status(&stmt, StatementStatus::FullscanStep),
                        sorts: status(&stmt, StatementStatus::Sort),
                        autoindex_rows: status(&stmt, StatementStatus::AutoIndex),
                        vm_steps: status(&stmt, StatementStatus::VmStep),
                    };
                    let run = status(&stmt, StatementStatus::Run);
                    let sql = stmt.sql();
                    let counters = profiler.run_counters(statement_key(&sql), run, sums);
                    profiler.statement(db, &sql, took, counters);
                }
            }),
        )
    }

    /// The counters of one run of a prepared statement, from the sums that
    /// SQLite keeps for it over `run` runs. `key` names the statement, as
    /// [`statement_key`] gives it. The first run reports its sums. A later
    /// run reports the difference from the run before it, so a reused
    /// statement counts each step once. Two statements with one text keep
    /// their own sums. A run whose run before is unknown reports nothing,
    /// because its sums hold runs that the profile did not see.
    pub fn run_counters(&self, key: Option<usize>, run: u64, sums: Counters) -> Counters {
        let Some(key) = key else {
            return if run > 1 { Counters::default() } else { sums };
        };
        let before = {
            let mut book = self.book();
            let before = book.sums.get(&key).copied();
            if book.sums.len() >= MAX_STATEMENTS && before.is_none() {
                // The sums of a finalized statement stay until the map is full.
                book.sums.clear();
            }
            book.sums.insert(key, (run, sums));
            before
        };
        match before {
            _ if run <= 1 => sums,
            Some((last, before)) if last + 1 == run => sums.since(before),
            _ => Counters::default(),
        }
    }

    /// Records one run of the statement `sql`.
    pub fn statement(&self, db: DbName, sql: &str, took: Duration, counters: Counters) {
        let text = collapse(sql);
        // The plan reads of the profiler are statements too.
        if text.is_empty() || text.to_ascii_uppercase().starts_with("EXPLAIN") {
            return;
        }
        let mut took = took;
        let paused = if took >= self.slow() {
            // SQLite times a statement with the wall clock, which jumps when
            // a Sprite wakes. A statement never outlasts its call.
            if let Some(started) = STARTED.with(std::cell::Cell::get) {
                took = took.min(started.elapsed());
            }
            self.paused_before(Instant::now(), took)
        } else {
            Duration::ZERO
        };
        let ran = took.saturating_sub(paused);
        let slow = ran >= self.slow();
        let stall = if slow {
            self.stalled_before(Instant::now(), took)
        } else {
            pressure::Stall::default()
        };
        let site = SITE.with(std::cell::Cell::get);
        let mut book = self.book();
        let full = book.statements.len() >= MAX_STATEMENTS;
        let key = if full && !book.statements.contains_key(&(db, text.clone())) {
            (db, String::from(OTHER))
        } else {
            (db, text.clone())
        };
        let known = book.statements.contains_key(&key);
        // Only a statement of a store call has its plan read. A migration
        // and a test that writes a row by hand run outside one.
        if !known && site.is_some() && key.1 != OTHER && has_plan(&key.1) {
            book.unplanned.entry(db).or_default().push(key.1.clone());
        }
        let stat = book
            .statements
            .entry(key.clone())
            .or_insert_with(|| StatementStat {
                db,
                sql: key.1.clone(),
                runs: 0,
                total: Duration::ZERO,
                max: Duration::ZERO,
                counters: Counters::default(),
                plan: None,
                flags: PlanFlags::default(),
            });
        stat.runs = stat.runs.saturating_add(1);
        stat.total = stat.total.saturating_add(ran);
        stat.max = stat.max.max(ran);
        stat.counters.add(counters);
        if slow {
            let site = site.map(|site| short_site(site));
            tracing::warn!(
                target: "littleguy::sql",
                db = db.as_str(),
                ms = ran.as_millis(),
                elapsed_ms = took.as_millis(),
                paused_ms = paused.as_millis(),
                disk_ms = stall.io.as_millis(),
                cpu_ms = stall.cpu.as_millis(),
                memory_ms = stall.memory.as_millis(),
                site = site.as_deref().unwrap_or("-"),
                sql = %text,
                "slow statement"
            );
            book.push_slow(Slow {
                at_ms: now_ms(),
                db,
                kind: SlowKind::Statement(text),
                took,
                site,
                paused,
                stall,
            });
        }
    }

    /// Records one slow event outside a store call, which ended now and
    /// took `took`: a busy drive of the engine, or a checkpoint of the
    /// replicator. Each one goes on the list, whatever the threshold. The
    /// caller decides what is slow.
    pub fn note(&self, db: DbName, kind: SlowKind, took: Duration, site: Option<String>) {
        if kind == SlowKind::Busy {
            self.busy.fetch_add(1, Ordering::Relaxed);
        }
        let end = Instant::now();
        let paused = self.paused_before(end, took);
        let stall = self.stalled_before(end, took);
        self.book().push_slow(Slow {
            at_ms: now_ms(),
            db,
            kind,
            took,
            site,
            paused,
            stall,
        });
    }

    /// Records one store call of `site`, which waited `waited` for the
    /// connection and held it `held`. A pause of the process counts in
    /// neither: no code ran then.
    pub fn call(
        &self,
        db: DbName,
        site: &'static Location<'static>,
        waited: Duration,
        held: Duration,
    ) {
        let slow = self.slow();
        // The call held the connection up to now, and waited before that.
        let end = Instant::now();
        let paused_held = self.paused_before(end, held);
        let paused_wait = end
            .checked_sub(held)
            .map_or(Duration::ZERO, |end| self.paused_before(end, waited));
        let ran_held = held.saturating_sub(paused_held);
        let ran_wait = waited.saturating_sub(paused_wait);
        let stall_held = if ran_held >= slow {
            self.stalled_before(end, held)
        } else {
            pressure::Stall::default()
        };
        let stall_wait = end
            .checked_sub(held)
            .filter(|_| ran_wait >= slow)
            .map_or_else(pressure::Stall::default, |end| {
                self.stalled_before(end, waited)
            });
        let mut book = self.book();
        let total = book.dbs.entry(db).or_default();
        total.calls = total.calls.saturating_add(1);
        total.waited = total.waited.saturating_add(ran_wait);
        total.max_wait = total.max_wait.max(ran_wait);
        total.held = total.held.saturating_add(ran_held);
        total.max_held = total.max_held.max(ran_held);
        let stat = book
            .sites
            .entry((db, site.file(), site.line()))
            .or_insert_with(|| SiteStat {
                db,
                site: short_site(site),
                calls: 0,
                held: Duration::ZERO,
                max_held: Duration::ZERO,
                max_wait: Duration::ZERO,
            });
        stat.calls = stat.calls.saturating_add(1);
        stat.held = stat.held.saturating_add(ran_held);
        stat.max_held = stat.max_held.max(ran_held);
        stat.max_wait = stat.max_wait.max(ran_wait);
        for (kind, took, paused, stall) in [
            (SlowKind::Wait, waited, paused_wait, stall_wait),
            (SlowKind::Call, held, paused_held, stall_held),
        ] {
            let ran = took.saturating_sub(paused);
            if ran >= slow {
                let site = short_site(site);
                tracing::warn!(
                    target: "littleguy::sql",
                    db = db.as_str(),
                    ms = ran.as_millis(),
                    elapsed_ms = took.as_millis(),
                    paused_ms = paused.as_millis(),
                    disk_ms = stall.io.as_millis(),
                    cpu_ms = stall.cpu.as_millis(),
                    memory_ms = stall.memory.as_millis(),
                    site = %site,
                    "slow store call ({})",
                    if kind == SlowKind::Wait { "waited" } else { "held" }
                );
                book.push_slow(Slow {
                    at_ms: now_ms(),
                    db,
                    kind,
                    took,
                    site: Some(site),
                    paused,
                    stall,
                });
            }
        }
    }

    /// Runs `f` on `conn`, which the caller waited `waited` for, and
    /// records the call under `site`. It reads the plan of each new
    /// statement after `f`, on the same connection.
    pub fn run<T>(
        &self,
        db: DbName,
        site: &'static Location<'static>,
        waited: Duration,
        conn: &mut Connection,
        f: impl FnOnce(&mut Connection) -> T,
    ) -> T {
        let previous = SITE.with(|cell| cell.replace(Some(site)));
        let start = Instant::now();
        let started = STARTED.with(|cell| cell.replace(Some(start)));
        let answer = f(conn);
        let held = start.elapsed();
        STARTED.with(|cell| cell.set(started));
        if !std::thread::panicking() {
            self.plan_new(db, conn);
        }
        SITE.with(|cell| cell.set(previous));
        self.call(db, site, waited, held);
        if !std::thread::panicking() {
            check_hold(db, site, held, self.paused_before(Instant::now(), held));
        }
        answer
    }

    /// Replaces the pause watch, for tests.
    #[cfg(test)]
    fn set_watch(&self, watch: pause::Watch) {
        *self.watch.lock().unwrap_or_else(PoisonError::into_inner) = watch;
    }

    /// Reads the plan of each new statement of `db` on `conn`.
    ///
    /// # Panics
    ///
    /// In a test, or with [`STRICT_VAR`] set to `1`, it panics on a plan that scans a growing table in full
    /// or builds an automatic index.
    pub fn plan_new(&self, db: DbName, conn: &Connection) {
        let unplanned = self.book().unplanned.remove(&db).unwrap_or_default();
        for sql in unplanned {
            let plan = explain(conn, &sql);
            let flags = match &plan {
                Plan::Lines(lines) => flags_of(&sql, lines, growing(db)),
                Plan::Failed(_) => PlanFlags::default(),
            };
            if !flags.is_clean() {
                tracing::warn!(
                    target: "littleguy::sql",
                    db = db.as_str(),
                    scans = ?flags.scans,
                    auto_index = flags.auto_index,
                    sql = %sql,
                    "a statement has a slow plan"
                );
            }
            assert!(
                !strict() || flags.is_clean(),
                "the {db} statement `{sql}` has a slow plan: {flags:?}, {plan:?}. \
                 Add an index (ADR sql-profiling)."
            );
            if let Some(stat) = self.book().statements.get_mut(&(db, sql)) {
                stat.plan = Some(plan);
                stat.flags = flags;
            }
        }
    }

    /// The totals of the connection of each database, without the
    /// statements. The metrics read it at each export, so it copies little.
    #[must_use]
    pub fn dbs(&self) -> Vec<(DbName, DbStat)> {
        let book = self.book();
        DbName::ALL
            .into_iter()
            .filter_map(|db| book.dbs.get(&db).map(|stat| (db, stat.clone())))
            .collect()
    }

    /// A copy of the totals.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let book = self.book();
        let mut statements: Vec<StatementStat> = book
            .statements
            .values()
            .filter(|stat| stat.runs > 0 || !stat.flags.is_clean())
            .cloned()
            .collect();
        statements.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.sql.cmp(&b.sql)));
        let mut sites: Vec<SiteStat> = book.sites.values().cloned().collect();
        sites.sort_by(|a, b| b.held.cmp(&a.held).then_with(|| a.site.cmp(&b.site)));
        Snapshot {
            slow: self.slow(),
            since_ms: book.since_ms,
            dbs: DbName::ALL
                .into_iter()
                .filter_map(|db| book.dbs.get(&db).map(|stat| (db, stat.clone())))
                .collect(),
            statements,
            sites,
            slow_list: book.slow.iter().cloned().collect(),
        }
    }
}

/// The key of the prepared statement whose text is `sql`.
///
/// `StmtRef` hides the statement pointer. `sqlite3_sql` returns the text
/// that the statement owns, so its address names the statement while it
/// lives. A finalized statement can leave its address to a new one. The new
/// one starts at run 1, which starts its sums again. A text that is not
/// valid UTF-8 is a copy, so it has no key.
#[expect(
    clippy::ptr_arg,
    reason = "the variant says whether the text is the statement's own"
)]
fn statement_key(sql: &Cow<'_, str>) -> Option<usize> {
    match sql {
        Cow::Borrowed(text) => Some(text.as_ptr() as usize),
        Cow::Owned(_) => None,
    }
}

/// The file and line of `site`, from `src/` on. A build on Windows writes
/// backslashes, and the profile reads the same on each system.
fn short_site(site: &Location<'_>) -> String {
    let path = site.file().replace('\\', "/");
    let file = path.as_str();
    let file = file.find("src/").map_or(file, |at| &file[at + 4..]);
    format!("{file}:{}", site.line())
}

/// The query plan of `sql` on `conn`. Each parameter binds as `NULL`.
#[must_use]
pub fn explain(conn: &Connection, sql: &str) -> Plan {
    let read = || -> rusqlite::Result<Vec<String>> {
        let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let nulls = vec![rusqlite::types::Null; statement.parameter_count()];
        let rows = statement.query_map(rusqlite::params_from_iter(nulls), |row| {
            row.get::<_, String>(3)
        })?;
        rows.collect()
    };
    match read() {
        Ok(lines) => Plan::Lines(lines),
        Err(error) => Plan::Failed(error.to_string()),
    }
}

/// The comment that marks a statement that reads a whole table on purpose,
/// such as `/* scan: a count for the import */`.
pub const SCAN_NOTE: &str = "/* scan:";

/// The words that can follow a table name and are not its alias.
const NOT_ALIAS: &[&str] = &[
    "WHERE",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "OUTER",
    "CROSS",
    "FULL",
    "NATURAL",
    "ON",
    "USING",
    "SET",
    "ORDER",
    "GROUP",
    "LIMIT",
    "VALUES",
    "DEFAULT",
    "SELECT",
    "UNION",
    "EXCEPT",
    "INTERSECT",
    "HAVING",
    "WINDOW",
    "RETURNING",
    "INDEXED",
    "NOT",
    "AS",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "AND",
    "OR",
    "OFFSET",
    "DO",
    "FROM",
    "INTO",
    "UPDATE",
];

/// The tables of `tables` that `sql` names, each with the name that a
/// plan gives it: the table name and each alias.
fn names_of(sql: &str, tables: &[&str]) -> Vec<(String, String)> {
    let tokens: Vec<&str> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|token| !token.is_empty())
        .collect();
    let mut names = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let Some(table) = tables.iter().find(|t| t.eq_ignore_ascii_case(token)) else {
            continue;
        };
        names.push(((*table).to_owned(), (*table).to_owned()));
        let next = tokens.get(at + 1).copied();
        let alias = match next {
            Some(word) if word.eq_ignore_ascii_case("AS") => tokens.get(at + 2).copied(),
            Some(word) if !NOT_ALIAS.iter().any(|k| k.eq_ignore_ascii_case(word)) => Some(word),
            _ => None,
        };
        if let Some(alias) = alias {
            names.push(((*table).to_owned(), alias.to_owned()));
        }
    }
    names
}

/// What the plan `lines` of `sql` shows, for the growing tables `tables`.
#[must_use]
pub fn flags_of(sql: &str, lines: &[String], tables: &[&str]) -> PlanFlags {
    let names = names_of(sql, tables);
    let mut flags = PlanFlags::default();
    // A statement that must read the whole table says so, with its reason,
    // in a comment that starts `/* scan:`. A count for an import is one.
    let bounded = is_bounded(sql, lines) || sql.contains(SCAN_NOTE);
    for line in lines {
        if line.starts_with("USE TEMP B-TREE") {
            flags.temp_sort = true;
        }
        // An automatic index on a growing table means a missing index. One
        // on a view or a common table expression is how SQLite joins it.
        if line.contains("AUTOMATIC")
            && let Some(name) = line.split_whitespace().nth(1)
            && names.iter().any(|(_, known)| known == name)
        {
            flags.auto_index = true;
        }
        let Some(rest) = line.strip_prefix("SCAN ") else {
            continue;
        };
        // A scan through an index reads in index order and often stops
        // at a limit. Only a bare scan reads each row.
        if rest.contains(' ') || bounded {
            continue;
        }
        if let Some((table, _)) = names.iter().find(|(_, name)| name == rest)
            && !flags.scans.contains(table)
        {
            flags.scans.push(table.clone());
        }
    }
    flags
}

/// Whether a scan of `sql` stops at its limit. It has a `LIMIT`, no
/// filter and no sort, so it reads at most the rows that it answers, in
/// the order of the table, such as the last rows of a log.
fn is_bounded(sql: &str, lines: &[String]) -> bool {
    let words: Vec<String> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_ascii_uppercase)
        .collect();
    let has = |word: &str| words.iter().any(|w| w == word);
    has("LIMIT")
        && !has("WHERE")
        && !has("GROUP")
        && !lines.iter().any(|line| line.starts_with("USE TEMP B-TREE"))
}

/// The text of `took` for a page, such as `1.25 ms`.
#[must_use]
pub fn millis(took: Duration) -> String {
    let micros = took.as_micros();
    format!("{}.{:02} ms", micros / 1000, (micros % 1000) / 10)
}

#[cfg(test)]
mod tests;
