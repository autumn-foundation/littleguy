//! The reads of the notes of the plans sort nothing (ADR `sql-profiling`).
//!
//! The mirror of the plans reads the notes of the goals and the open ideas
//! before each recall and each connect (ADR 0050). One statement reads the
//! notes of all the owners. It walks the owners, and the notes of each
//! owner through the index on the owner and the id. An `ORDER BY` on the
//! owner and the id still sorts every row in a temporary B-tree, because
//! SQLite cannot know the order of the rows of `json_each`. The read keeps
//! the notes of each owner apart, so only the order within one owner
//! counts.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::sql_profile::{DbName, global};

/// One hour, in milliseconds.
const HOUR_MS: i64 = 3_600_000;

/// The sorts of the statements that read notes, in one read.
fn note_sorts(
    read: impl FnOnce() -> Result<(), Box<dyn std::error::Error>>,
) -> Result<u64, Box<dyn std::error::Error>> {
    global().reset();
    read()?;
    Ok(global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| stat.db == DbName::Stores && stat.sql.contains("_notes AS n"))
        .map(|stat| stat.counters.sorts)
        .sum())
}

#[test]
fn the_reads_of_the_notes_sort_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    let mut at = 0;
    // Notes of the ideas and goals interleave, so the ids of one owner
    // are not next to each other.
    let mut ideas = Vec::new();
    for n in 0..8 {
        at += HOUR_MS;
        ideas.push(stores.add_idea(&format!("i{n}"), &format!("Idea {n}"), "Why.", at)?);
    }
    let mut goals = Vec::new();
    for n in 0..4 {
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
        goals.push(id);
    }
    for k in 0..7 {
        for (n, id) in ideas.iter().enumerate().rev() {
            at += HOUR_MS;
            stores.research_idea(&format!("i{n}-{k}"), *id, &format!("Note {k}."), at)?;
        }
        for (n, id) in goals.iter().enumerate().rev() {
            at += HOUR_MS;
            stores.goal_progress(&format!("g{n}-{k}"), *id, &format!("Check {k}."), false, at)?;
        }
    }
    let mut current = None;
    let sorts = note_sorts(|| {
        current = Some(stores.current_plans()?);
        Ok(())
    })?;
    let current = current.ok_or("no read")?;
    assert_eq!(current.ideas.len(), 8, "8 ideas are open");
    assert_eq!(current.goals.len(), 4, "4 goals are active");
    for idea in &current.ideas {
        let texts: Vec<&str> = idea.notes.iter().map(|note| note.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Note 2.", "Note 3.", "Note 4.", "Note 5.", "Note 6."],
            "idea {} lists its newest notes, oldest first",
            idea.id
        );
    }
    for goal in &current.goals {
        let texts: Vec<&str> = goal.notes.iter().map(|note| note.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Check 2.", "Check 3.", "Check 4.", "Check 5.", "Check 6."],
            "goal {} lists its newest notes, oldest first",
            goal.id
        );
    }
    assert_eq!(
        sorts, 0,
        "the reads of the notes of the current plans sorted {sorts} times"
    );
    let sorts = note_sorts(|| {
        stores.plans()?;
        Ok(())
    })?;
    assert_eq!(
        sorts, 0,
        "the reads of the notes of the plans sorted {sorts} times"
    );
    Ok(())
}
