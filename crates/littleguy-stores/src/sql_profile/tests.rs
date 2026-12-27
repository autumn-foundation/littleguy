use std::panic::Location;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::*;

/// A profiler and a connection that reports to it under the database
/// with no growing table, so no plan panics.
fn profiled(slow: Duration) -> (Arc<Profiler>, Connection) {
    let profiler = Arc::new(Profiler::new(slow));
    let mut conn = Connection::open_in_memory().unwrap();
    profiler.attach(&mut conn, DbName::OAuth).unwrap();
    conn.execute_batch(
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, owner TEXT NOT NULL, body TEXT NOT NULL);",
    )
    .unwrap();
    (profiler, conn)
}

#[track_caller]
fn here() -> &'static Location<'static> {
    Location::caller()
}

#[test]
fn a_statement_counts_its_runs_and_its_plan() {
    let (profiler, mut conn) = profiled(Duration::from_secs(60));
    for owner in ["ann", "bob", "cy"] {
        profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
            conn.execute(
                "INSERT INTO notes (owner, body)
                 VALUES (?1, 'x')",
                [owner],
            )
            .unwrap();
        });
    }
    let snapshot = profiler.snapshot();
    let insert = snapshot
        .statements
        .iter()
        .find(|stat| stat.sql.starts_with("INSERT INTO notes"))
        .unwrap();
    assert_eq!(
        insert.sql,
        "INSERT INTO notes (owner, body) VALUES (?1, 'x')"
    );
    assert_eq!(insert.runs, 3);
    assert!(insert.max <= insert.total);
    assert!(matches!(insert.plan, Some(Plan::Lines(_))));
    assert!(insert.counters.vm_steps > 0);
    // The plan read is not a statement of zerg.
    assert!(
        snapshot
            .statements
            .iter()
            .all(|stat| !stat.sql.starts_with("EXPLAIN"))
    );
    let (db, stat) = &snapshot.dbs[0];
    assert_eq!(*db, DbName::OAuth);
    assert_eq!(stat.calls, 3);
    assert_eq!(snapshot.sites.len(), 1);
    assert!(snapshot.sites[0].site.starts_with("sql_profile/tests.rs:"));
    assert_eq!(snapshot.slow_list.len(), 0);
}

#[test]
fn a_full_scan_shows_in_the_counters() {
    let (profiler, mut conn) = profiled(Duration::from_secs(60));
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
        for n in 0..50 {
            conn.execute(
                "INSERT INTO notes (owner, body) VALUES (?1, 'x')",
                [format!("o{n}")],
            )
            .unwrap();
        }
        let found: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE owner = ?1",
                ["o7"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, 1);
    });
    let snapshot = profiler.snapshot();
    let select = snapshot
        .statements
        .iter()
        .find(|stat| stat.sql.starts_with("SELECT count(*)"))
        .unwrap();
    assert!(select.counters.fullscan_steps >= 49, "{select:?}");
    let Some(Plan::Lines(lines)) = &select.plan else {
        panic!("no plan: {select:?}");
    };
    assert_eq!(lines, &["SCAN notes"]);
}

#[test]
fn a_slow_statement_and_call_are_kept_with_their_site() {
    let (profiler, mut conn) = profiled(Duration::ZERO);
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
        conn.execute("DELETE FROM notes", []).unwrap();
    });
    let snapshot = profiler.snapshot();
    let statement = snapshot
        .slow_list
        .iter()
        .find(|slow| matches!(&slow.kind, SlowKind::Statement(sql) if sql == "DELETE FROM notes"))
        .unwrap();
    assert!(
        statement
            .site
            .as_deref()
            .is_some_and(|site| site.starts_with("sql_profile/tests.rs:"))
    );
    assert!(
        snapshot
            .slow_list
            .iter()
            .any(|slow| slow.kind == SlowKind::Call)
    );
    assert!(
        snapshot
            .slow_list
            .iter()
            .any(|slow| slow.kind == SlowKind::Wait)
    );
}

#[test]
fn a_noted_event_goes_on_the_slow_list_whatever_the_threshold() {
    // The threshold is far above the event: the caller decided it is slow.
    let (profiler, _conn) = profiled(Duration::from_secs(3_600));
    let took = Duration::from_millis(5_004);
    profiler.note(
        DbName::Runtime,
        SlowKind::Busy,
        took,
        Some(String::from("drive 1, WAL 4096 bytes")),
    );
    profiler.note(DbName::Runtime, SlowKind::Checkpoint, took, None);
    let slow = profiler.snapshot().slow_list;
    assert_eq!(slow.len(), 2);
    // The newest comes first.
    assert_eq!(slow[0].kind, SlowKind::Checkpoint);
    assert_eq!(slow[0].site, None);
    assert_eq!(slow[1].kind, SlowKind::Busy);
    assert_eq!(slow[1].db, DbName::Runtime);
    assert_eq!(slow[1].took, took);
    assert_eq!(slow[1].site.as_deref(), Some("drive 1, WAL 4096 bytes"));
}

/// The count of busy drives only grows. A reset of the page and a full
/// slow list do not change it, so a reader in a busy process can trust it.
#[test]
fn the_busy_count_survives_a_reset_and_a_full_slow_list() {
    let profiler = Profiler::new(Duration::ZERO);
    assert_eq!(profiler.busy_drives(), 0);
    profiler.note(
        DbName::Runtime,
        SlowKind::Busy,
        Duration::from_secs(5),
        None,
    );
    profiler.note(DbName::Runtime, SlowKind::Checkpoint, Duration::ZERO, None);
    assert_eq!(profiler.busy_drives(), 1, "only a busy note counts");
    profiler.reset();
    for _ in 0..=RECENT_SLOW {
        profiler.note(DbName::Runtime, SlowKind::Call, Duration::ZERO, None);
    }
    assert!(
        profiler
            .snapshot()
            .slow_list
            .iter()
            .all(|slow| slow.kind != SlowKind::Busy)
    );
    assert_eq!(profiler.busy_drives(), 1);
}

#[test]
fn the_slow_list_keeps_the_last_ones() {
    let profiler = Profiler::new(Duration::ZERO);
    for n in 0..(RECENT_SLOW + 5) {
        profiler.statement(
            DbName::Stores,
            &format!("SELECT {n}"),
            Duration::from_millis(1),
            Counters::default(),
        );
    }
    let snapshot = profiler.snapshot();
    assert_eq!(snapshot.slow_list.len(), RECENT_SLOW);
    let last = format!("SELECT {}", RECENT_SLOW + 4);
    assert_eq!(snapshot.slow_list[0].kind, SlowKind::Statement(last));
}

#[test]
fn statements_past_the_limit_count_as_other() {
    let profiler = Profiler::new(Duration::from_secs(60));
    for n in 0..(MAX_STATEMENTS + 3) {
        profiler.statement(
            DbName::Stores,
            &format!("SELECT {n}"),
            Duration::from_millis(1),
            Counters::default(),
        );
    }
    let snapshot = profiler.snapshot();
    assert_eq!(snapshot.statements.len(), MAX_STATEMENTS + 1);
    let other = snapshot
        .statements
        .iter()
        .find(|stat| stat.sql == OTHER)
        .unwrap();
    assert_eq!(other.runs, 3);
}

#[test]
fn a_reset_clears_the_totals() {
    let profiler = Profiler::new(Duration::ZERO);
    profiler.statement(
        DbName::Stores,
        "SELECT 1",
        Duration::from_millis(3),
        Counters::default(),
    );
    profiler.reset();
    let snapshot = profiler.snapshot();
    assert_eq!(snapshot.statements.len(), 0);
    assert_eq!(snapshot.slow_list.len(), 0);
    assert_eq!(snapshot.dbs.len(), 0);
}

#[test]
fn a_plan_flags_a_bare_scan_of_a_growing_table_by_its_alias() {
    let lines = |all: &[&str]| {
        all.iter()
            .map(|line| (*line).to_owned())
            .collect::<Vec<_>>()
    };
    let tables = &["wakes"];
    let flags = flags_of(
        "SELECT * FROM wakes w JOIN agents a ON a.name = w.agent WHERE w.status = ?1",
        &lines(&[
            "SCAN w",
            "SEARCH a USING INDEX sqlite_autoindex_agents_1 (name=?)",
        ]),
        tables,
    );
    assert_eq!(flags.scans, ["wakes"]);
    let flags = flags_of(
        "SELECT * FROM wakes AS w WHERE w.owner = ?1 ORDER BY w.due_ms",
        &lines(&[
            "SEARCH w USING INDEX wakes_owner (owner=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ]),
        tables,
    );
    assert_eq!(flags.scans.len(), 0);
    assert!(flags.temp_sort);
    assert!(flags.is_clean());
    // A scan of a small table, or through an index, is fine.
    let flags = flags_of(
        "SELECT * FROM agents a JOIN wakes ON wakes.agent = a.name ORDER BY wakes.id LIMIT 5",
        &lines(&["SCAN a", "SCAN wakes USING INDEX wakes_due"]),
        tables,
    );
    assert!(flags.is_clean());
    let flags = flags_of(
        "SELECT * FROM agents a JOIN wakes ON wakes.agent = a.name",
        &lines(&[
            "SCAN a",
            "SEARCH wakes USING AUTOMATIC COVERING INDEX (agent=?)",
        ]),
        tables,
    );
    assert!(flags.auto_index);
    assert!(!flags.is_clean());
}

#[test]
fn a_scan_note_marks_a_whole_table_read_on_purpose() {
    let lines = vec![String::from("SCAN wakes")];
    let tables = &["wakes"];
    assert!(!flags_of("SELECT count(*) FROM wakes", &lines, tables).is_clean());
    let noted = "SELECT count(*) FROM wakes /* scan: the import counts each row */";
    assert!(flags_of(noted, &lines, tables).is_clean());
}

#[test]
fn an_automatic_index_on_a_common_table_expression_is_no_missing_index() {
    let lines = vec![String::from(
        "SEARCH marked USING AUTOMATIC PARTIAL COVERING INDEX (signal_seq=?)",
    )];
    let sql = "WITH marked AS (SELECT * FROM wakes) SELECT * FROM marked WHERE signal_seq = ?1";
    assert!(flags_of(sql, &lines, &["wakes"]).is_clean());
}

#[test]
fn an_unknown_table_leaves_a_failed_plan() {
    let conn = Connection::open_in_memory().unwrap();
    assert!(matches!(
        explain(&conn, "SELECT * FROM nothing"),
        Plan::Failed(_)
    ));
    assert_eq!(
        explain(&conn, "SELECT ?1 + ?2"),
        Plan::Lines(vec![String::from("SCAN CONSTANT ROW")])
    );
}

#[test]
fn millis_reads_as_a_page_shows_it() {
    assert_eq!(millis(Duration::from_micros(1250)), "1.25 ms");
    assert_eq!(millis(Duration::from_secs(2)), "2000.00 ms");
}

#[test]
fn the_slow_threshold_reads_whole_milliseconds() {
    assert_eq!(slow_of(None), Ok(DEFAULT_SLOW));
    assert_eq!(slow_of(Some(" ")), Ok(DEFAULT_SLOW));
    assert_eq!(slow_of(Some("250")), Ok(Duration::from_millis(250)));
    assert_eq!(slow_of(Some("0")), Ok(Duration::ZERO));
    assert!(slow_of(Some("1.5")).is_err());
    assert!(slow_of(Some("-3")).is_err());
}

#[test]
fn a_reused_statement_counts_each_run_once() {
    let (profiler, mut conn) = profiled(Duration::from_secs(60));
    let fresh = |profiler: &Profiler| {
        profiler
            .snapshot()
            .statements
            .into_iter()
            .find(|stat| stat.sql == "SELECT count(*) FROM notes")
            .map(|stat| stat.counters.vm_steps)
    };
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
        let mut statement = conn.prepare("SELECT count(*) FROM notes").unwrap();
        let _: i64 = statement.query_row([], |row| row.get(0)).unwrap();
    });
    let once = fresh(&profiler).unwrap();
    assert!(once > 0);
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
        let mut statement = conn.prepare("SELECT count(*) FROM notes").unwrap();
        for _ in 0..3 {
            let _: i64 = statement.query_row([], |row| row.get(0)).unwrap();
        }
    });
    // Four runs of the same work: SQLite sums 1, 2 and 3 runs for the
    // reused statement, and the profile takes each difference.
    assert_eq!(fresh(&profiler).unwrap(), once * 4);
}

#[test]
fn two_statements_with_one_text_keep_their_own_counters() {
    let (profiler, mut conn) = profiled(Duration::from_secs(60));
    let sql = "SELECT count(*) FROM notes WHERE id > ?1";
    let steps = |profiler: &Profiler| {
        profiler
            .snapshot()
            .statements
            .into_iter()
            .find(|stat| stat.sql == sql)
            .map_or(0, |stat| stat.counters.vm_steps)
    };
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
        for n in 0..40 {
            conn.execute(
                "INSERT INTO notes (id, owner, body) VALUES (?1, 'o', 'x')",
                [n],
            )
            .unwrap();
        }
    });
    // One run each, alone, on a fresh statement: a reads every row, b few.
    let mut alone = |bound: i64| {
        profiler.reset();
        profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
            let mut statement = conn.prepare(sql).unwrap();
            let _: i64 = statement.query_row([bound], |row| row.get(0)).unwrap();
        });
        steps(&profiler)
    };
    let a = alone(-1);
    let b = alone(38);
    assert!(a > b, "{a} {b}");
    profiler.reset();
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |conn| {
        let mut first = conn.prepare(sql).unwrap();
        let mut second = conn.prepare(sql).unwrap();
        for _ in 0..2 {
            let _: i64 = first.query_row([-1], |row| row.get(0)).unwrap();
            let _: i64 = second.query_row([38], |row| row.get(0)).unwrap();
        }
    });
    assert_eq!(steps(&profiler), 2 * a + 2 * b);
}

mod pauses {
    use std::time::{Duration, Instant};

    use super::super::pause::{LATE, TICK, Watch};

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn steady_notes_record_no_pause() {
        let t0 = Instant::now();
        let mut watch = Watch::new(t0);
        for n in 1..=20 {
            watch.note(t0 + secs(n));
        }
        assert_eq!(watch.paused_within(t0, t0 + secs(20)), Duration::ZERO);
    }

    #[test]
    fn a_late_note_records_the_pause_inside_a_call() {
        let t0 = Instant::now();
        let mut watch = Watch::new(t0);
        // The process stops after the note at t0 and runs again at 600 s.
        watch.note(t0 + secs(600));
        // A call from 0.5 s to 600.2 s ran for 0.2 s.
        let start = t0 + Duration::from_millis(500);
        let end = t0 + Duration::from_millis(600_200);
        assert_eq!(
            watch.paused_within(start, end),
            Duration::from_millis(599_500)
        );
        // A call after the resume saw no pause.
        assert_eq!(
            watch.paused_within(t0 + secs(601), t0 + secs(602)),
            Duration::ZERO
        );
    }

    #[test]
    fn a_call_that_ends_before_the_watch_wakes_sees_the_pause() {
        let t0 = Instant::now();
        let watch = Watch::new(t0);
        // No note since t0, and the call ends 1,800 s later.
        let paused = watch.paused_within(t0, t0 + secs(1_800));
        assert_eq!(paused, secs(1_800));
    }

    #[test]
    fn a_short_delay_is_not_a_pause() {
        let t0 = Instant::now();
        let mut watch = Watch::new(t0);
        watch.note(t0 + TICK + LATE);
        assert_eq!(watch.paused_within(t0, t0 + TICK + LATE), Duration::ZERO);
    }
}

/// A profiler whose process stood still from 700 s to `awake` before now.
fn paused_until(awake: Duration) -> Arc<Profiler> {
    let (profiler, _conn) = profiled(Duration::from_millis(50));
    let now = Instant::now();
    let mut watch = pause::Watch::new(now.checked_sub(Duration::from_secs(700)).unwrap());
    watch.note(now.checked_sub(awake).unwrap());
    profiler.set_watch(watch);
    profiler
}

#[test]
fn a_slow_call_says_how_much_of_it_was_a_pause() {
    let profiler = paused_until(Duration::from_secs(2));
    profiler.call(
        DbName::OAuth,
        here(),
        Duration::ZERO,
        Duration::from_secs(650),
    );
    let snapshot = profiler.snapshot();
    let call = snapshot
        .slow_list
        .iter()
        .find(|slow| slow.kind == SlowKind::Call)
        .unwrap();
    assert!(call.paused > Duration::from_secs(640), "{call:?}");
    // The totals hold the time that code ran, not the pause.
    let site = &snapshot.sites[0];
    assert!(site.max_held < Duration::from_secs(3), "{site:?}");
}

/// The fleet logs showed waits of 600 s that were all pause.
#[test]
fn a_call_that_only_paused_is_not_slow() {
    let profiler = paused_until(Duration::from_millis(1));
    let long = Duration::from_secs(600);
    profiler.call(DbName::OAuth, here(), long, Duration::ZERO);
    profiler.call(DbName::OAuth, here(), Duration::ZERO, long);
    profiler.statement(DbName::OAuth, "SELECT 1", long, Counters::default());
    let slow = profiler.snapshot().slow_list;
    assert!(slow.is_empty(), "{slow:?}");
}

/// SQLite takes the time of a statement from the wall clock. The clock
/// jumps at a wake, so a statement once took 666 s in a call of 601 s.
#[test]
fn a_statement_never_outlasts_its_call() {
    let (profiler, mut conn) = profiled(Duration::from_millis(50));
    let inner = Arc::clone(&profiler);
    profiler.run(DbName::OAuth, here(), Duration::ZERO, &mut conn, |_| {
        inner.statement(
            DbName::OAuth,
            "SELECT 1",
            Duration::from_secs(66),
            Counters::default(),
        );
    });
    let slow = profiler.snapshot().slow_list;
    assert!(slow.is_empty(), "{slow:?}");
}

#[test]
fn a_fast_call_reports_no_pause() {
    let (profiler, _conn) = profiled(Duration::ZERO);
    profiler.call(
        DbName::OAuth,
        here(),
        Duration::ZERO,
        Duration::from_millis(1),
    );
    let slow = profiler.snapshot().slow_list;
    assert!(slow.iter().all(|slow| slow.paused.is_zero()), "{slow:?}");
}

#[test]
#[should_panic(expected = "held the connection for 11000 ms")]
fn a_call_that_holds_the_connection_past_the_limit_fails_a_test() {
    check_hold(
        DbName::Stores,
        here(),
        HOLD_LIMIT + Duration::from_secs(1),
        Duration::ZERO,
    );
}

#[test]
fn a_hold_that_was_mostly_a_pause_passes() {
    check_hold(
        DbName::Stores,
        here(),
        Duration::from_secs(600),
        Duration::from_secs(599),
    );
}
