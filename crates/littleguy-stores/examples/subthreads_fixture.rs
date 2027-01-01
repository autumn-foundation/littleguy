//! Fills `memory.db` with the side threads of a long-lived agent, for
//! `cargo xtask profile sql --threads` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features subthreads --example
//! subthreads_fixture -- <memory.db> fill <threads>`
//!
//! `... -- <memory.db> start <thread>` starts a turn of one thread, and
//! `... end <thread>` ends it, on the file of a daemon that runs. So a page
//! shows a turn that works for as long as the profile needs it.
//!
//! The fixture calls the store as the daemon does, and its shape is fixed,
//! so two runs make the same rows:
//!
//! - One thread opens each day. The main chat opens four of five, each with
//!   a brief. The owner opens the fifth, with no brief.
//! - The first message names a thread. One in ten has no name, since the
//!   owner opened it and wrote nothing.
//! - Most threads get no second message. One in seven gets 3 more, and one
//!   in 30 gets 12 more. Each message ran.
//! - One in six holds text from outside.
//! - The owner archived three of four threads, but none of the last ten.

use std::process::ExitCode;

use littleguy_core::SubthreadId;
use littleguy_core::subthread::{Event, Marks};
use littleguy_stores::SqliteStores;
use littleguy_stores::subthread_asks::{Asked, Asker};
use littleguy_stores::subthreads::Opener;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The first day of the fixture: 2025-12-13.
const START_MS: i64 = 1_765_584_000_000;

/// One minute and one day.
const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 1_440 * MINUTE_MS;

/// The newest threads, of which the owner archived none.
const FRESH: u32 = 10;

/// The messages of the main chat after the brief of thread `n`.
const fn more_messages(n: u32) -> u32 {
    if n % 30 == 7 {
        12
    } else if n % 7 == 3 {
        3
    } else {
        0
    }
}

/// Runs each message of `id` that waits, one minute each.
fn run_asks(stores: &SqliteStores, id: SubthreadId, now_ms: &mut i64) -> Outcome {
    while let Some(ask) = stores.next_ask(id)? {
        stores.move_subthread(id, Event::Start, *now_ms)?;
        stores.begin_turn(id, &ask.key, (ask.attended, true), 0, 0)?;
        *now_ms += MINUTE_MS;
        stores.end_ask(ask.id)?;
        stores.move_subthread(id, Event::End, *now_ms)?;
        stores.reported(id)?;
    }
    Ok(())
}

/// The main chat of a message for thread `n`.
const fn asker(n: u32, key: &str, now_ms: i64) -> Asker<'_> {
    Asker {
        key,
        attended: !n.is_multiple_of(4),
        marks: Marks {
            outside: n.is_multiple_of(6),
            colleague: false,
        },
        now_ms,
    }
}

/// Opens thread `n` through the main chat, and runs its messages.
fn of_the_assistant(stores: &SqliteStores, n: u32, now_ms: &mut i64) -> Outcome<SubthreadId> {
    let title = format!("Job {n}: look at the fares to Lisbon");
    let brief = format!("{title}. Compare the hotels near Alfama, and write the best to a file.");
    let key = format!("open-{n}");
    let Asked::Waits(thread) = stores.open_asked(Some(&title), &brief, &asker(n, &key, *now_ms))?
    else {
        return Err(format!("thread {n} did not open").into());
    };
    run_asks(stores, thread.id, now_ms)?;
    for message in 0..more_messages(n) {
        let key = format!("ask-{n}-{message}");
        let text = format!("Look at week {message} of job {n} too.");
        stores.ask_subthread(thread.id, &text, &asker(n, &key, *now_ms))?;
        run_asks(stores, thread.id, now_ms)?;
    }
    Ok(thread.id)
}

/// Opens thread `n` as the owner does on the page.
fn of_the_owner(stores: &SqliteStores, n: u32, now_ms: i64) -> Outcome<SubthreadId> {
    let id = stores
        .open_subthread(
            &format!("owner-{n}"),
            None,
            Opener::Owner,
            (None, None),
            now_ms,
        )?
        .id;
    if !n.is_multiple_of(10) {
        stores.name_subthread(id, &format!("My question {n} about the trip"), true)?;
        stores.move_subthread(id, Event::Start, now_ms)?;
        stores.move_subthread(id, Event::End, now_ms + MINUTE_MS)?;
    }
    Ok(id)
}

fn fill(stores: &SqliteStores, threads: u32) -> Outcome {
    for n in 1..=threads {
        let mut now_ms = START_MS + i64::from(n) * DAY_MS;
        let id = if n.is_multiple_of(5) {
            of_the_owner(stores, n, now_ms)?
        } else {
            of_the_assistant(stores, n, &mut now_ms)?
        };
        if !n.is_multiple_of(4) && n + FRESH <= threads {
            stores.move_subthread(id, Event::Archive, now_ms + MINUTE_MS)?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(db), Some(verb), Some(number)) = (
        args.next(),
        args.next(),
        args.next().and_then(|number| number.parse::<u32>().ok()),
    ) else {
        eprintln!("usage: subthreads_fixture <memory.db> fill|start|end <number>");
        return ExitCode::FAILURE;
    };
    let run = || -> Outcome {
        let stores = SqliteStores::open(&db)?;
        // One fixed time, so the page of each run shows the same rows.
        let at_ms = START_MS + 3_650 * DAY_MS;
        match verb.as_str() {
            "fill" => fill(&stores, number)?,
            "start" => {
                stores.move_subthread(SubthreadId::new(number)?, Event::Start, at_ms)?;
            }
            "end" => {
                stores.move_subthread(SubthreadId::new(number)?, Event::End, at_ms)?;
            }
            other => return Err(format!("no command {other}").into()),
        }
        Ok(())
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("subthreads_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
