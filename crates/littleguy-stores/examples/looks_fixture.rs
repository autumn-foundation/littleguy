//! Fills `memory.db` and a skills folder for the nightly look for real cases
//! of each skill, for `cargo xtask profile sql --looks` (ADR
//! `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features session-cases --example
//! looks_fixture -- <memory.db> fill <skills folder> <days> <messages>`
//!
//! The rows go through the calls of the daemon, so the log is trimmed as an
//! owner has it. The shape is fixed, so two runs make the same rows at the
//! same ages:
//!
//! - The library holds 32 kept skills, the most that the engine takes.
//! - The assistant answered 40 messages a day. Each op names or loads two
//!   skills and four tools, as in `logs_fixture`. The gate names one skill
//!   in five and no run ever loads it.
//! - The newest `messages` ops are the ones that the harness sends to the
//!   daemon, with the ids `cli-1` and up.
//! - Each night but the last one had its look. A skill that three ops loaded
//!   since its last look got another one.
//!
//! `-- <memory.db> due` asks for a look, as the end of a reflection does.
//! `-- <memory.db> looks` prints how old the look of each skill is.

use std::path::Path;
use std::process::ExitCode;

use littleguy_core::MessageId;
use littleguy_stores::SqliteStores;
use littleguy_stores::gate_log::Load;
use littleguy_stores::session_cases::CaseOf;

type Failure = Box<dyn std::error::Error>;

/// The ops of one day.
const OPS: u32 = 40;

/// The kept skills, and the tools that the ops load in turn.
const SKILLS: u32 = 32;
const TOOLS: u32 = 24;

/// The fewest loads since the last look that give a skill another one
/// (`MIN_LOADS` in `crates/littleguy/src/session_cases.rs`).
const MIN_LOADS: u32 = 3;

/// The key that asks for a look (`DUE_KEY` in the same file).
const DUE_KEY: &str = "session_look_due";

/// One hour and one day.
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// A fixed number for `n` with no pattern that a reader sees.
const fn mixed(n: u32) -> u32 {
    let n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
    let n = (n ^ (n >> 12)).wrapping_mul(0x297a_2d39);
    n ^ (n >> 15)
}

fn now_ms() -> Result<i64, Failure> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(i64::try_from(now.as_millis())?)
}

/// The name of the kept skill `n`.
fn name(n: u32) -> String {
    format!("skill-{n:02}")
}

/// The two skills of op `n`, each with whether the op loaded it.
fn skills_of(n: u32) -> [(u32, bool); 2] {
    [0, 1].map(|k| {
        let skill = mixed(n * 2 + k) % SKILLS;
        (skill, !skill.is_multiple_of(5))
    })
}

/// The rows of op `n`, which ended at `at_ms` for the message `message`.
fn op(n: u32, at_ms: i64, message: &MessageId) -> Vec<Load> {
    let piece = |kind: &str, name: String, loaded: bool| Load {
        at_ms,
        fingerprint: String::from("off"),
        kind: kind.to_owned(),
        name,
        p: None,
        routed: !loaded,
        loaded,
        message: Some(message.clone()),
    };
    let mut rows: Vec<Load> = skills_of(n)
        .into_iter()
        .map(|(skill, loaded)| piece("skill", name(skill), loaded))
        .collect();
    rows.extend((0..4).map(|k| {
        let tool = mixed(n * 4 + k + 7) % TOOLS;
        piece("tool", format!("tool_{tool:02}"), true)
    }));
    rows
}

/// Writes the `SKILL.md` of each kept skill to `dir`.
fn install(dir: &Path) -> Result<(), Failure> {
    for n in 0..SKILLS {
        let name = name(n);
        let folder = dir.join(&name);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: \"How the owner wants task {n} done\"\n\
                 author: owner\n---\n\n1. Read the page of task {n}.\n2. Write what changed.\n"
            ),
        )?;
    }
    Ok(())
}

/// Fills the store at `db` and the folder `dir` with `days` days, of which
/// the newest `messages` ops are messages of the runtime database.
fn fill(db: &str, dir: &Path, days: u32, messages: u32) -> Result<(), Failure> {
    install(dir)?;
    let stores = SqliteStores::open(db)?;
    let end_ms = now_ms()? - HOUR_MS;
    let ops = OPS * days;
    let step = DAY_MS / i64::from(OPS);
    // The loads since the last look of each skill, and that look.
    let mut since = vec![(0_u32, None::<i64>); usize::try_from(SKILLS)?];
    for n in 0..ops {
        let back = ops - 1 - n;
        let at_ms = end_ms - i64::from(back) * step;
        let id = if back < messages {
            format!("cli-{}", messages - back)
        } else {
            format!("gone-{n}")
        };
        stores.record_loads(&op(n, at_ms, &MessageId::new(id)?))?;
        for (skill, loaded) in skills_of(n) {
            since[usize::try_from(skill)?].0 += u32::from(loaded);
        }
        // The night after the last op of a day. The harness runs the last one.
        if back > 0 && back.is_multiple_of(OPS) {
            for (loads, look) in &mut since {
                if *loads >= MIN_LOADS {
                    (*loads, *look) = (0, Some(at_ms + step / 2));
                }
            }
        }
    }
    for (n, (_, look)) in (0..).zip(since) {
        if let Some(at_ms) = look {
            stores.note_session_look(CaseOf::Skill(&name(n)), at_ms)?;
        }
    }
    Ok(())
}

/// Prints the age of the look of each skill in whole hours.
fn looks(db: &str) -> Result<(), Failure> {
    let stores = SqliteStores::open(db)?;
    let now_ms = now_ms()?;
    for n in 0..SKILLS {
        let name = name(n);
        match stores.session_look(CaseOf::Skill(&name))? {
            Some(at_ms) => println!("{name}: {} h ago", (now_ms - at_ms) / HOUR_MS),
            None => println!("{name}: never"),
        }
    }
    Ok(())
}

/// Runs the verb of `args`. Returns `false` for arguments that do not read.
fn run(args: &[String]) -> Result<bool, Failure> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [db, "fill", dir, days, messages] => {
            fill(db, Path::new(dir), days.parse()?, messages.parse()?)?;
        }
        [db, "due"] => SqliteStores::open(db)?.set_skill_evals_meta(DUE_KEY, "due")?,
        [db, "looks"] => looks(db)?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!(
                "usage: looks_fixture <memory.db> (fill <skills folder> <days> <messages> | due | looks)"
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("looks_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
