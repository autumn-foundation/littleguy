//! Fills `memory.db` with the goals and ideas of a long-lived agent, for
//! `cargo xtask profile sql` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features plans --example plans_fixture
//! -- <memory.db> <ideas> <goals>`
//!
//! The fixture goes through the public calls of the store, as the plan
//! tools do: an idea is filed, researched, and then answered or dropped,
//! and a goal is proposed, accepted, checked, and then done, declined or
//! dropped. The shape is fixed, so two runs make the same file:
//!
//! - One idea in four stays open, up to the cap of the store, two in three
//!   are answered, and the rest are dropped. The research notes of an idea
//!   follow a skewed cycle: most ideas hold a few, a few hold many.
//! - Of eight goals, three are active, one waits as a proposal, two are
//!   done, one is declined and one is dropped. The progress notes of a goal
//!   follow a skewed cycle: a daily check of a long goal writes many.
//! - One goal in five has no check interval, and one in three comes from
//!   an idea, so both columns hold NULLs.

use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::plans::{MAX_ACTIVE_GOALS, MAX_OPEN_IDEAS, MAX_PROPOSED_GOALS};

/// The research notes of each idea, in a fixed cycle.
const IDEA_NOTES: [u32; 12] = [1, 2, 3, 1, 8, 2, 1, 25, 4, 1, 2, 12];

/// The progress notes of each goal that was ever active, in a fixed cycle.
const GOAL_NOTES: [u32; 7] = [3, 10, 1, 40, 6, 2, 90];

/// The first moment of the fixture: 2025-12-13, a year before its reads.
const START_MS: i64 = 1_765_584_000_000;

/// One hour, the step of the clock between two writes of the fixture.
const HOUR_MS: i64 = 3_600_000;

/// The arguments: the file, the count of ideas and the count of goals.
fn arguments() -> Option<(String, u32, u32)> {
    let mut args = std::env::args().skip(1);
    let db = args.next()?;
    let ideas = args.next()?.parse().ok()?;
    let goals = args.next()?.parse().ok()?;
    Some((db, ideas, goals))
}

/// The clock of the fixture: each write is one hour after the last.
struct Clock(i64);

impl Clock {
    const fn tick(&mut self) -> i64 {
        self.0 += HOUR_MS;
        self.0
    }
}

/// Files `count` ideas, and answers the ids of those that stay open, which
/// may seed a goal.
fn ideas(
    stores: &SqliteStores,
    count: u32,
    clock: &mut Clock,
) -> Result<Vec<i64>, Box<dyn std::error::Error>> {
    let mut open = Vec::new();
    for n in 0..count {
        let id = stores.add_idea(
            &format!("idea-{n}"),
            &format!("Idea {n}: watch the price of the Lisbon flights"),
            &format!("Idea {n} came up while the owner planned the trip in May."),
            clock.tick(),
        )?;
        let notes = IDEA_NOTES[n as usize % IDEA_NOTES.len()];
        for k in 0..notes {
            stores.research_idea(
                &format!("idea-{n}-note-{k}"),
                id,
                &format!("Note {k} on idea {n}: the fares moved again this week."),
                clock.tick(),
            )?;
        }
        match n % 12 {
            // The store keeps at most `MAX_OPEN_IDEAS` open, the new one
            // included. Short of that cap, a long history answers the idea,
            // as research does, so the next one can be filed.
            0..=2 if i64::try_from(open.len())? + 1 < MAX_OPEN_IDEAS => open.push(id),
            11 => {
                stores.drop_idea(id)?;
            }
            _ => stores.conclude_idea(
                &format!("idea-{n}-end"),
                id,
                &format!("Idea {n} is answered: book in March."),
                clock.tick(),
            )?,
        }
    }
    Ok(open)
}

/// Proposes `count` goals and moves each to its place in the cycle.
fn goals(
    stores: &SqliteStores,
    count: u32,
    open_ideas: &[i64],
    clock: &mut Clock,
) -> Result<(), Box<dyn std::error::Error>> {
    // The store keeps at most `MAX_PROPOSED_GOALS` waiting and
    // `MAX_ACTIVE_GOALS` active, the next one included. Short of each cap, a
    // long history declines or finishes the goal, so the next one fits.
    let mut waiting = 0;
    let mut active = 0;
    for n in 0..count {
        let every = (n % 5 != 0).then_some(86_400);
        // A goal promotes its idea, so each open idea seeds one goal at most.
        let idea = (n % 3 == 0)
            .then(|| open_ideas.get(n as usize))
            .flatten()
            .copied();
        let id = stores.propose_goal(
            &format!("goal-{n}"),
            &format!("Goal {n}: keep the trip budget under the line"),
            &format!("Goal {n} keeps the owner from a surprise bill."),
            every,
            idea,
            clock.tick(),
        )?;
        let wait = n % 8 == 3 && waiting + 1 < MAX_PROPOSED_GOALS;
        let stay = matches!(n % 8, 0..=2) && active + 1 < MAX_ACTIVE_GOALS;
        match n % 8 {
            3 if wait => {
                waiting += 1;
                continue;
            }
            3 | 6 => {
                stores.decline_goal(id)?;
                continue;
            }
            _ => {}
        }
        stores.accept_goal(id, clock.tick())?;
        let notes = GOAL_NOTES[n as usize % GOAL_NOTES.len()];
        for k in 0..notes {
            stores.goal_progress(
                &format!("goal-{n}-note-{k}"),
                id,
                &format!("Check {k} of goal {n}: the budget holds."),
                false,
                clock.tick(),
            )?;
        }
        match n % 8 {
            0..=2 if stay => active += 1,
            0..=2 | 4 | 5 => stores.goal_progress(
                &format!("goal-{n}-end"),
                id,
                &format!("Goal {n} is done."),
                true,
                clock.tick(),
            )?,
            7 => {
                stores.drop_goal(id)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let Some((db, idea_count, goal_count)) = arguments() else {
        eprintln!("usage: plans_fixture <memory.db> <ideas> <goals>");
        return ExitCode::FAILURE;
    };
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        let stores = SqliteStores::open(&db)?;
        let mut clock = Clock(START_MS);
        let open = ideas(&stores, idea_count, &mut clock)?;
        goals(&stores, goal_count, &open, &mut clock)?;
        Ok(())
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("plans_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
