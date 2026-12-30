//! Fills `memory.db` with the proposals of a long-lived agent that has a
//! council, for `cargo xtask profile sql --council` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features council,scripts --example
//! council_fixture -- <memory.db> fill <days>` fills the file. With `marks`
//! in place of `fill <days>`, it prints each council mark, one JSON line
//! for each.
//!
//! The fixture goes through the public calls of the store, as the tools,
//! the daemon and the owner do. The shape is fixed, so two runs make the
//! same file:
//!
//! - The assistant drafts a skill each second day. It proposes a goal on
//!   one day in four and drafts a script on another. So a year has 364
//!   proposals.
//! - Each proposal gets its mark. One in five comes from an op that read
//!   outside text, so the owner decides it. The council decides the rest.
//!   One decision in three declines.
//! - At the end four proposals wait for the owner: a goal on which the
//!   council had a split vote, a goal with no mark, a skill and a script
//!   from ops that read outside text. The daemon marks the goal with no
//!   mark at its first tick. The council has nothing to decide, so the
//!   daemon calls no model.

use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::council::{Outcome, ProposalKind};
use littleguy_stores::scripts::{Script, ScriptDraft};
use littleguy_stores::skill_drafts::DraftEvals;

type Failure = Box<dyn std::error::Error>;

/// The first moment of the fixture: 2025-12-13, a year before its reads.
const START_MS: i64 = 1_765_584_000_000;

/// One day, the step of the clock between two proposals.
const DAY_MS: i64 = 86_400_000;

/// The votes that a decision keeps, as the daemon writes them.
const VOTES: &str = r#"[{"accept":true,"reason":"It fits the charter."}]"#;

/// Files the proposal `n` of `kind` at `now_ms`. Returns its id.
fn file(stores: &SqliteStores, kind: ProposalKind, n: u32, now_ms: i64) -> Result<i64, Failure> {
    let key = format!("{}-{n}", kind.as_str());
    Ok(match kind {
        ProposalKind::Goal => stores.propose_goal(
            &key,
            &format!("Goal {n}: keep the trip budget under the line"),
            &format!("Goal {n} keeps the owner from a surprise bill."),
            (!n.is_multiple_of(5)).then_some(86_400),
            None,
            now_ms,
        )?,
        ProposalKind::Skill => stores.add_skill_draft(
            &key,
            &format!("skill-{n}"),
            &format!("How the owner wants report {n} done, step by step"),
            "1. Read the last report.\n2. Write the new one.",
            DraftEvals::NONE,
            now_ms,
        )?,
        ProposalKind::Script => stores.add_script_draft(&key, &script_draft(n, now_ms), now_ms)?,
    })
}

/// The script draft `n`.
fn script_draft(n: u32, now_ms: i64) -> ScriptDraft {
    ScriptDraft {
        id: 0,
        name: format!("script-{n}"),
        runtime: String::from("python3"),
        description: format!("Counts the lines of report {n}"),
        code: format!("print({n})\n"),
        created_ms: now_ms,
        usage: String::new(),
        purpose: format!("Keep report {n} current."),
    }
}

/// Closes the proposal `id` of `kind`, as the council or the owner does.
fn close(
    stores: &SqliteStores,
    (kind, id): (ProposalKind, i64),
    n: u32,
    accepted: bool,
    now_ms: i64,
) -> Result<(), Failure> {
    let closed = match (kind, accepted) {
        (ProposalKind::Goal, true) => {
            // A goal ends, so the next one fits under the cap.
            stores.accept_goal(id, now_ms)? && stores.drop_goal(id)?
        }
        (ProposalKind::Goal, false) => stores.decline_goal(id)?,
        (ProposalKind::Skill, _) => stores.close_skill_draft(id, accepted)?,
        (ProposalKind::Script, false) => stores.decline_script_draft(id)?,
        (ProposalKind::Script, true) => {
            let draft = script_draft(n, now_ms);
            stores.accept_script_draft(
                id,
                &Script {
                    file: format!("{}.py", draft.name),
                    name: draft.name,
                    runtime: draft.runtime,
                    description: draft.description,
                    sha256: format!("{n:064x}"),
                    accepted_ms: now_ms,
                    usage: draft.usage,
                },
            )?
        }
    };
    if closed {
        Ok(())
    } else {
        Err(format!("{} {id} did not wait", kind.as_str()).into())
    }
}

/// Fills the file with the proposals of `days` days.
fn fill(stores: &SqliteStores, days: u32) -> Result<(), Failure> {
    let mut now_ms = START_MS;
    for n in 0..days {
        now_ms += DAY_MS;
        let kind = match n % 4 {
            0 | 2 => ProposalKind::Skill,
            1 => ProposalKind::Goal,
            _ => ProposalKind::Script,
        };
        let id = file(stores, kind, n, now_ms)?;
        let tainted = n.is_multiple_of(5);
        stores.mark_proposals(now_ms, tainted)?;
        let accepted = !n.is_multiple_of(3);
        close(stores, (kind, id), n, accepted, now_ms)?;
        if !tainted {
            let outcome = if accepted {
                Outcome::Accepted
            } else {
                Outcome::Declined
            };
            stores.record_council(kind, id, outcome, VOTES, now_ms)?;
        }
    }
    now_ms += DAY_MS;
    let split = file(stores, ProposalKind::Goal, days, now_ms)?;
    stores.mark_proposals(now_ms, false)?;
    stores.record_council(ProposalKind::Goal, split, Outcome::Escalated, VOTES, now_ms)?;
    file(stores, ProposalKind::Skill, days + 1, now_ms)?;
    file(stores, ProposalKind::Script, days + 2, now_ms)?;
    stores.mark_proposals(now_ms, true)?;
    file(stores, ProposalKind::Goal, days + 3, now_ms + DAY_MS)?;
    Ok(())
}

/// Prints each council mark of the file `db`.
fn marks(db: &str) -> Result<(), Failure> {
    let conn = rusqlite::Connection::open(db)?;
    let mut statement = conn.prepare(
        "SELECT json_array(kind, item, tainted, decided) FROM council_marks ORDER BY kind, item",
    )?;
    for line in statement.query_map([], |row| row.get::<_, String>(0))? {
        println!("{}", line?);
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = || -> Result<(), Failure> {
        match args[..] {
            [db, "fill", days] => fill(&SqliteStores::open(db)?, days.parse()?),
            [db, "marks"] => marks(db),
            _ => Err("usage: council_fixture <memory.db> fill <days> | marks".into()),
        }
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("council_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
