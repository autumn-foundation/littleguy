//! A tick with a council reads only the proposals that wait, however many
//! marks the store holds (ADR `sql-profiling`).
//!
//! A daemon with a council marks the new proposals at each tick, which is
//! once a second, and then looks for one to decide. The store keeps the
//! mark of each proposal that the council or the owner ever decided. A
//! statement that walks those marks does more work each week.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use std::error::Error;

use littleguy_stores::SqliteStores;
use littleguy_stores::council::CouncilKinds;
use littleguy_stores::scripts::ScriptDraft;
use littleguy_stores::skill_drafts::DraftEvals;
use littleguy_stores::sql_profile::{DbName, global};

/// Files a goal, a skill draft and a script draft. Returns their ids.
fn file(stores: &SqliteStores, n: u32) -> Result<[i64; 3], Box<dyn Error>> {
    let name = format!("report-{n}");
    let goal = stores.propose_goal(&format!("g{n}"), &name, "Why.", None, None, 1)?;
    let skill = stores.add_skill_draft(
        &format!("s{n}"),
        &name,
        "When a report is due.",
        "1. Write it.",
        DraftEvals::NONE,
        1,
    )?;
    let script = stores.add_script_draft(
        &format!("c{n}"),
        &ScriptDraft {
            id: 0,
            name,
            runtime: String::from("python3"),
            description: String::from("Counts lines."),
            code: String::from("print(1)"),
            created_ms: 1,
            usage: String::new(),
            purpose: String::from("Keep the report current."),
        },
        1,
    )?;
    Ok([goal, skill, script])
}

/// The council may take each kind, but no goal of a tainted op.
const KINDS: CouncilKinds = CouncilKinds {
    goals: true,
    skills: true,
    scripts: true,
    tainted_goals: false,
    vetted_scripts: false,
};

/// The VM steps of the four statements of one tick that finds nothing to
/// do, after `decided` decided proposals of each kind. One of each kind
/// waits for the owner: it is from an op that read outside text.
fn steps(decided: u32) -> Result<u64, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    for n in 1..=decided {
        let [goal, skill, script] = file(&stores, n)?;
        assert_eq!(stores.mark_proposals(0, false)?, 3);
        assert!(stores.decline_goal(goal)?);
        assert!(stores.close_skill_draft(skill, false)?);
        assert!(stores.decline_script_draft(script)?);
    }
    file(&stores, 0)?;
    assert_eq!(stores.mark_proposals(0, true)?, 3);
    global().reset();
    assert_eq!(stores.mark_proposals(0, true)?, 0, "each one has its mark");
    assert_eq!(stores.next_for_council(KINDS)?, None, "the owner decides");
    let stats = global().snapshot().statements;
    let marks: Vec<u64> = stats
        .iter()
        .filter(|stat| stat.db == DbName::Stores && stat.sql.contains("council_marks"))
        .map(|stat| stat.counters.vm_steps)
        .collect();
    assert_eq!(marks.len(), 4, "one mark for each kind, and one look");
    Ok(marks.iter().sum())
}

#[test]
fn a_tick_costs_the_same_after_any_number_of_decisions() {
    let few = steps(3).unwrap();
    let many = steps(100).unwrap();
    assert_eq!(
        few, many,
        "a tick took {few} VM steps after 3 decisions of each kind, and {many} after 100"
    );
}
