//! The nightly look for real cases reads the load log once for every kept
//! skill (ADR `sql-profiling`).
//!
//! It once ran one statement for each skill. A skill that no op loads never
//! gets a look, so its statement walked the whole log each night.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_core::MessageId;
use littleguy_stores::SqliteStores;
use littleguy_stores::gate_log::Load;
use littleguy_stores::session_cases::CaseOf;
use littleguy_stores::sql_profile::{DbName, global};

/// The rows of the log.
const ROWS: i64 = 600;

/// The statements and the VM steps of the reads for `skills` skills. Ops
/// load only the first one, and only that one had a look.
fn read(stores: &SqliteStores, skills: usize) -> Result<(u64, u64), Box<dyn std::error::Error>> {
    let names: Vec<String> = (0..skills).map(|n| format!("skill-{n}")).collect();
    global().reset();
    let looks = stores.skill_looks()?;
    let since: Vec<(&str, i64)> = names
        .iter()
        .map(|name| (name.as_str(), looks.get(name).copied().unwrap_or_default()))
        .collect();
    let loads = stores.skill_loads_after(&since)?;
    assert_eq!(loads.len(), skills);
    assert_eq!(loads[0].len(), 99, "the loads after the look");
    assert!(loads[1..].iter().all(Vec::is_empty));
    let read: Vec<_> = global()
        .snapshot()
        .statements
        .into_iter()
        .filter(|stat| stat.db == DbName::Stores && stat.sql.starts_with("SELECT"))
        .collect();
    Ok((
        read.iter().map(|stat| stat.runs).sum(),
        read.iter().map(|stat| stat.counters.vm_steps).sum(),
    ))
}

#[test]
fn more_skills_read_no_more_of_the_log() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    let loads = (0..ROWS)
        .map(|n| {
            Ok(Load {
                at_ms: n,
                fingerprint: String::from("off"),
                kind: String::from("skill"),
                name: String::from("skill-0"),
                p: None,
                routed: false,
                loaded: true,
                message: Some(MessageId::new(format!("cli-{n}"))?),
            })
        })
        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
    stores.record_loads(&loads)?;
    stores.note_session_look(CaseOf::Skill("skill-0"), 500)?;

    let few = read(&stores, 2)?;
    let many = read(&stores, 32)?;
    assert_eq!(few.0, 2, "one read of the looks and one of the log");
    assert_eq!(many, few);
    Ok(())
}
