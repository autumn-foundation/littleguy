//! Fills `memory.db` with the kept news of an owner who does not open the
//! web chat, for `cargo xtask profile sql` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --example news_fixture -- <memory.db> <rows>`
//!
//! Each heartbeat that finds news writes a turn that no person asked for.
//! An owner who reads the replies on a chat service never marks the web
//! chat as seen, so each such turn stays as a row of the kept news until
//! the store drops the oldest at its cap (ADR `news-outlives-the-window`).
//! The fixture writes the rows through `settle_news`, as the loop does,
//! one row for each settle. The shape is fixed, so two runs make the same
//! file:
//!
//! - The anchor of a row names a turn of an older conversation, so no row
//!   finds its turn in the window of the live one. Each row left it.
//! - The texts follow a skewed cycle of lengths: most news is a line or
//!   two, a few hold a long summary.

use std::process::ExitCode;

use littleguy_core::unread::TAIL;
use littleguy_stores::SqliteStores;
use littleguy_stores::seen::{NewsPlan, SeenMark};

/// The sentences of each news text, in a fixed cycle.
const SENTENCES: [usize; 10] = [1, 2, 1, 3, 1, 8, 2, 1, 4, 20];

/// The messages of the older conversation between two news turns: the
/// tick prompt, the news and a few turns of the owner.
const MESSAGES_PER_NEWS: u64 = 7;

/// The arguments: the file and the count of rows.
fn arguments() -> Option<(String, u64)> {
    let mut args = std::env::args().skip(1);
    let db = args.next()?;
    let rows = args.next()?.parse().ok()?;
    Some((db, rows))
}

/// A print of a message of the older conversation. It is fixed for `n`,
/// and no message of the live conversation has it.
const fn print(n: u64) -> u64 {
    n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5EED_0000_0000_0000
}

/// The anchor of the news turn `n`: the count of messages up to it, and
/// the prints of the last few.
fn anchor(n: u64) -> SeenMark {
    let turns = (n + 1) * MESSAGES_PER_NEWS;
    let tail = (turns - TAIL as u64..turns).map(print).collect();
    SeenMark { turns, tail }
}

/// The text of the news turn `n`.
fn text(n: u64) -> String {
    let sentences = SENTENCES[usize::try_from(n).unwrap_or(0) % SENTENCES.len()];
    (0..sentences)
        .map(|k| {
            format!(
                "News {n}, line {k}: the fare to Lisbon moved and the hotel near Alfama wrote back."
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn fill(db: &str, rows: u64) -> Result<(), Box<dyn std::error::Error>> {
    let stores = SqliteStores::open(db)?;
    for n in 0..rows {
        stores.settle_news(None, |_, _| NewsPlan {
            keep: vec![(anchor(n), text(n))],
            drop: Vec::new(),
        })?;
    }
    let kept = stores.kept_news()?.len();
    println!("{kept} kept news rows in {db}");
    Ok(())
}

fn main() -> ExitCode {
    let Some((db, rows)) = arguments() else {
        eprintln!("usage: news_fixture <memory.db> <rows>");
        return ExitCode::FAILURE;
    };
    match fill(&db, rows) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("news_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
