//! The heartbeat precheck asks two small questions, however many goals and
//! ideas the store holds (ADR `sql-profiling`).
//!
//! Each heartbeat asks whether it has work: a goal that is due, or an open
//! idea to research. Between two checks of the goals, the second question
//! decides. A precheck that reads the whole plans listing to answer it runs
//! the goals, the open ideas, the answered ideas and the notes of each, six
//! statements in all, at every tick of an idle daemon.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::sql_profile::{DbName, global};

/// The most statements that one precheck may run: the due goals, and
/// whether an idea is open.
const MAX_STATEMENTS: u64 = 2;

/// The most VM steps that one precheck may take. The two questions stop at
/// the first row that answers them.
const MAX_VM_STEPS: u64 = 200;

/// One hour, in milliseconds.
const HOUR_MS: i64 = 3_600_000;

/// Files `ideas` ideas with three notes each, and answers every third one.
/// Proposes `goals` goals with a daily check, accepts each, and checks each
/// three times.
fn plans(stores: &SqliteStores, ideas: u32, goals: u32) -> Result<(), Box<dyn std::error::Error>> {
    let mut at = 0;
    let mut tick = || {
        at += HOUR_MS;
        at
    };
    for n in 0..ideas {
        let id = stores.add_idea(&format!("i{n}"), &format!("Idea {n}"), "Why.", tick())?;
        for k in 0..3 {
            stores.research_idea(&format!("i{n}-{k}"), id, &format!("Note {k}."), tick())?;
        }
        if n % 3 == 0 {
            stores.conclude_idea(&format!("i{n}-end"), id, "Answered.", tick())?;
        }
    }
    for n in 0..goals {
        let id = stores.propose_goal(
            &format!("g{n}"),
            &format!("Goal {n}"),
            "Why.",
            Some(86_400),
            None,
            tick(),
        )?;
        stores.accept_goal(id, tick())?;
        for k in 0..3 {
            stores.goal_progress(
                &format!("g{n}-{k}"),
                id,
                &format!("Check {k}."),
                false,
                tick(),
            )?;
        }
    }
    Ok(())
}

#[test]
fn the_heartbeat_precheck_reads_little() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    plans(&stores, 90, 12)?;
    // A heartbeat between two checks: the first next check is a moment off.
    let first_check = stores
        .plans()?
        .goals
        .iter()
        .filter_map(|goal| goal.next_check_ms)
        .min()
        .ok_or("no goal waits for a check")?;
    let between = first_check - 1;
    assert_eq!(stores.due_goals(between)?, Vec::<i64>::new());
    global().reset();
    assert!(
        stores.heartbeat_has_work(between, true),
        "60 ideas are open"
    );
    assert!(!stores.heartbeat_has_work(between, false), "no goal is due");
    let stats: Vec<_> = global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| stat.db == DbName::Stores)
        .collect();
    let statements: u64 = stats.iter().map(|stat| stat.runs).sum();
    let steps: u64 = stats.iter().map(|stat| stat.counters.vm_steps).sum();
    assert!(
        statements <= 2 * MAX_STATEMENTS,
        "two prechecks over 12 goals and 90 ideas ran {statements} statements"
    );
    assert!(
        steps <= 2 * MAX_VM_STEPS,
        "two prechecks over 12 goals and 90 ideas took {steps} VM steps"
    );
    Ok(())
}
