//! `cargo xtask profile sql --threads`: the SQL work of an open side thread
//! page.
//!
//! The run fills `memory.db` with the side threads of a long-lived agent
//! (`littleguy-stores/examples/subthreads_fixture.rs`). Then it starts a
//! real `lg serve`, signs in with a link of the owner, and starts a turn of
//! the newest thread. It gets what a browser gets in one minute with that
//! page open: the page, the looks at the turn each 2 seconds, the list each
//! 10 seconds and the unread count once. The turn works for the whole
//! minute, so no look gets a turn back.

use std::fmt::Write as _;
use std::path::Path;

use smop::prelude::*;

use super::workspace::{get, paged_config, sign_in};
use super::{SqlArgs, percent, phase, rows, serve, snapshot};

/// The looks at a turn that works, and the reads of the list, in one
/// minute (`TURN_EVERY` and `LIST_EVERY` in
/// `crates/littleguy/src/web/pages/threads.rs`).
const LOOKS: u32 = 30;
const LISTS: u32 = 6;

/// Runs `subthreads_fixture` on the `memory.db` of `home`.
fn fixture(root: &Path, home: &Path, verb: &str, number: u32) -> Result<()> {
    sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--features",
            "subthreads",
            "--example",
            "subthreads_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .args([verb, &number.to_string()])
        .dir(root)
        .echo()
        .run()?;
    Ok(())
}

/// The path of a look at the turn of thread `id`, from a page with no turn.
fn look(id: u32) -> String {
    format!("/threads/{id}/ended?before=0&key=")
}

/// The status of an answer with the head `head`.
fn status(head: &str) -> &str {
    head.split_whitespace().nth(1).unwrap_or_default()
}

/// `body` with no token of the session, so two runs give the same text.
fn plain(body: &str) -> String {
    let mark = "name=\"_csrf\" value=\"";
    let token = body
        .split_once(mark)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(token, _)| token);
    token
        .filter(|token| !token.is_empty())
        .map_or_else(|| body.to_owned(), |token| body.replace(token, "TOKEN"))
}

/// The page and the look of each thread, and of one that is not there. The
/// newest thread works at the first pass and rests at the second.
fn answers(address: &str, cookie: &str, threads: u32, out: &mut String) -> Result<()> {
    for id in 1..=threads + 1 {
        for path in [format!("/threads/{id}"), look(id)] {
            let (head, body) = get(address, &path, Some(cookie))?;
            writeln!(out, "<!-- {path}: {} -->\n{}", status(&head), plain(&body))?;
        }
    }
    Ok(())
}

/// Profiles one minute of the page of the newest of `threads` threads.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    threads: u32,
    args: &SqlArgs,
) -> Result<()> {
    fixture(root, home, "fill", threads)?;
    let daemon = serve(lg_bin, home, log, &paged_config()?)?;
    let socket = home.join("lg.sock");
    // The turn starts after the daemon does, which goes on with a cut turn.
    fixture(root, home, "start", threads)?;
    let (address, cookie) = sign_in(&socket)?;
    let page = format!("/threads/{threads}");
    let look = look(threads);
    let list = format!("/threads?open={threads}");
    // The first view of a session opens what each later one reuses.
    get(&address, &page, Some(&cookie))?;

    let start = snapshot(&socket)?;
    let mut parts = Vec::new();
    let mut before = start.clone();
    for (what, path, times, expected) in [
        ("the page", page.as_str(), 1, "200"),
        ("a look at the turn", look.as_str(), LOOKS, "204"),
        ("the list", list.as_str(), LISTS, "200"),
        ("the unread count", "/chat/unread", 1, "200"),
    ] {
        for _ in 0..times {
            let (head, _) = get(&address, path, Some(&cookie))?;
            if status(&head) != expected {
                bail!("{path} did not answer {expected}: {head}");
            }
        }
        let after = snapshot(&socket)?;
        let ran = rows(&before, &after);
        let runs: u64 = ran.iter().map(|row| row.runs).sum();
        let [steps, scans]: [u64; 2] =
            std::array::from_fn(|n| ran.iter().map(|row| row.counters[n]).sum());
        parts.push((what, times, runs, steps, scans));
        before = after;
    }

    let total = parts.iter().map(|part| part.3).sum();
    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: one minute of a side thread page beside {threads} threads\n\n\
         `cargo xtask profile sql --threads {threads}`. The turn of the thread works for the \
         whole minute. Each request is one `GET` over HTTP.\n\n\
         | request | in a minute | statements | VM steps | share of VM steps | full-scan steps |\n\
         |---|---:|---:|---:|---:|---:|"
    )?;
    for (what, times, runs, steps, scans) in parts {
        writeln!(
            report,
            "| {what} | {times} | {runs} | {steps} | {} | {scans} |",
            percent(steps, total)
        )?;
    }
    writeln!(report)?;
    phase(&mut report, "The whole minute", &start, &before)?;
    if let Some(path) = &args.answers {
        let mut pages = String::new();
        answers(&address, &cookie, threads, &mut pages)?;
        fixture(root, home, "end", threads)?;
        answers(&address, &cookie, threads, &mut pages)?;
        fs::write_string(root.join(path), &pages)?;
    }
    daemon.stop()?;
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_holds_no_token_of_its_session() {
        let page = "<input name=\"_csrf\" value=\"a1\"><meta content=\"a1\">b";
        assert_eq!(
            plain(page),
            "<input name=\"_csrf\" value=\"TOKEN\"><meta content=\"TOKEN\">b"
        );
        assert_eq!(plain("no form"), "no form");
        assert_eq!(status("HTTP/1.0 204 No Content\r\n"), "204");
    }
}
