//! The read of the current plans costs the same, however many ideas the
//! owner answered (ADR `sql-profiling`).
//!
//! The mirror of the plans reads the goals and the open ideas before each
//! recall and each connect (ADR 0050). It never shows an answered idea. A
//! read of the whole listing also sorts every answered idea by its closing
//! note, and reads the notes of the newest twenty. The answered ideas only
//! grow over the life of an agent, so that read grows with them.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::sql_profile::{DbName, global};

/// The statements of one read: the goals, the open ideas, the notes of
/// the goals and the notes of the ideas.
const STATEMENTS: u64 = 4;

/// One hour, in milliseconds.
const HOUR_MS: i64 = 3_600_000;

/// The statements and the VM steps of one read of the current plans.
fn cost(stores: &SqliteStores) -> Result<(u64, u64), Box<dyn std::error::Error>> {
    global().reset();
    let current = stores.current_plans()?;
    assert_eq!(current.ideas.len(), 30, "30 ideas are open");
    assert_eq!(current.goals.len(), 6, "6 goals are active");
    let stats: Vec<_> = global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| stat.db == DbName::Stores)
        .collect();
    Ok((
        stats.iter().map(|stat| stat.runs).sum(),
        stats.iter().map(|stat| stat.counters.vm_steps).sum(),
    ))
}

/// Files `count` ideas with three notes each, from `first` on, and answers
/// each one when `answer` holds.
fn ideas(
    stores: &SqliteStores,
    first: u32,
    count: u32,
    answer: bool,
    at: &mut i64,
) -> Result<(), Box<dyn std::error::Error>> {
    for n in first..first + count {
        *at += HOUR_MS;
        let id = stores.add_idea(&format!("i{n}"), &format!("Idea {n}"), "Why.", *at)?;
        for k in 0..3 {
            *at += HOUR_MS;
            stores.research_idea(&format!("i{n}-{k}"), id, &format!("Note {k}."), *at)?;
        }
        if answer {
            *at += HOUR_MS;
            stores.conclude_idea(&format!("i{n}-end"), id, "Answered.", *at)?;
        }
    }
    Ok(())
}

#[test]
fn the_current_plans_skip_the_answered_ideas() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    let mut at = 0;
    ideas(&stores, 0, 30, false, &mut at)?;
    for n in 0..6 {
        at += HOUR_MS;
        let id = stores.propose_goal(
            &format!("g{n}"),
            &format!("Goal {n}"),
            "Why.",
            Some(86_400),
            None,
            at,
        )?;
        stores.accept_goal(id, at)?;
        at += HOUR_MS;
        stores.goal_progress(&format!("g{n}-0"), id, "Checked.", false, at)?;
    }
    ideas(&stores, 30, 5, true, &mut at)?;
    let (statements, few) = cost(&stores)?;
    ideas(&stores, 35, 200, true, &mut at)?;
    let (_, many) = cost(&stores)?;
    assert_eq!(
        statements, STATEMENTS,
        "one read of the current plans ran {statements} statements"
    );
    assert_eq!(
        many, few,
        "the read took {few} VM steps with 5 answered ideas and {many} with 205"
    );
    Ok(())
}
