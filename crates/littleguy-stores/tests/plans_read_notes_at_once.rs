//! The plans read takes the same few statements, however many goals and
//! ideas it lists (ADR `sql-profiling`).
//!
//! The plans page, the plans tool, each recall and each heartbeat precheck
//! read the plans. The read lists the active and proposed goals, the open
//! ideas and the newest answered ones, each with its newest notes. A read
//! that asks for the notes of each goal and each idea alone runs one
//! statement for each of them. With 16 goals, 53 open ideas and 20 answered
//! ones, that read ran 92 statements, and each one sorted its notes.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::plans::LISTED_NOTES;
use littleguy_stores::sql_profile::{DbName, global};

/// The most statements that one plans read may run: the goals, the open
/// ideas, the answered ideas, the notes of the goals and the notes of the
/// ideas.
const MAX_STATEMENTS: u64 = 5;

/// Files `ideas` ideas with three notes each, and answers every third one.
/// Proposes `goals` goals, accepts each, and checks each three times.
fn plans(stores: &SqliteStores, ideas: u32, goals: u32) -> Result<(), Box<dyn std::error::Error>> {
    let mut at = 0;
    let mut tick = || {
        at += 1;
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
            Some(3_600),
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
fn the_plans_read_takes_few_statements() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    plans(&stores, 90, 12)?;
    global().reset();
    let read = stores.plans()?;
    assert_eq!(read.goals.len(), 12);
    assert_eq!(read.ideas.len(), 60);
    assert_eq!(read.answered.len(), 20);
    let notes = usize::try_from(LISTED_NOTES)?.min(3);
    assert!(read.goals.iter().all(|goal| goal.notes.len() == notes));
    assert!(read.ideas.iter().all(|idea| idea.notes.len() == notes));
    let statements: u64 = global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Stores)
        .map(|stat| stat.runs)
        .sum();
    assert!(
        statements <= MAX_STATEMENTS,
        "the plans read of 12 goals, 60 open and 20 answered ideas ran {statements} statements"
    );
    Ok(())
}
