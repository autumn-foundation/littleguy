//! `cargo xtask profile sql --workspace`: the SQL work of one view of each
//! tab of the workspace page.
//!
//! The run fills `memory.db` with the library of a long-lived agent: kept
//! skills, kept scripts, goals and ideas, each with its drafts and its log.
//! Then it starts a real `lg serve`, signs in with a link of the owner, and
//! gets each tab over HTTP, as a browser does. The patches stay off, since
//! they need an integration with a token, so their tab does not show.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;

use smop::prelude::*;

use super::{SqlArgs, ask, phase, rows, scripts, seed_plans, seed_skills, serve, snapshot};

/// The bind of the pages in the config of the profiled daemon.
const ANY_PORT: &str = "127.0.0.1:0";

/// The config of a daemon whose pages the run gets. They bind a port that
/// is free now, since a sign-in link names the port of the config.
pub(super) fn paged_config() -> Result<String> {
    let free = TcpListener::bind(ANY_PORT)
        .and_then(|listener| listener.local_addr())
        .context("finding a free port")?;
    Ok(crate::profile::DAEMON_CONFIG.replace(ANY_PORT, &free.to_string()))
}

/// The config of the run: the skills with no evals, and the scripts with
/// the sandbox that they need.
fn config() -> Result<String> {
    Ok(format!(
        "{}{}{}",
        paged_config()?,
        super::SKILLS_CONFIG,
        scripts::CONFIG
    ))
}

/// The turns of history that give the goals and ideas of the fixture.
const PLAN_TURNS: u32 = 800;

/// The tabs, in the order of the page.
const TABS: [&str; 7] = [
    "files", "goals", "ideas", "notes", "memory", "skills", "scripts",
];

/// The tabs whose statements and plans the report holds. Files lists nothing
/// that the counts name, and skills is the longest listing.
const SHOWN: [&str; 2] = ["files", "skills"];

/// The address and the path of an `http://` link.
fn split(link: &str) -> Result<(&str, &str)> {
    let rest = link
        .strip_prefix("http://")
        .context("the link is not http")?;
    let at = rest.find('/').context("the link has no path")?;
    Ok(rest.split_at(at))
}

/// The head and the body of the answer to `GET path`. The request is
/// HTTP/1.0, so the body comes whole and with no chunks.
pub(super) fn get(address: &str, path: &str, cookie: Option<&str>) -> Result<(String, String)> {
    let mut stream = TcpStream::connect(address).context("connecting to the pages")?;
    let mut request = format!("GET {path} HTTP/1.0\r\nHost: {address}\r\n");
    if let Some(cookie) = cookie {
        write!(request, "Cookie: {cookie}\r\n")?;
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let (head, body) = answer
        .split_once("\r\n\r\n")
        .context("the page answered no head")?;
    Ok((head.to_owned(), body.to_owned()))
}

/// The cookies that the answer `head` sets, as one `Cookie` value.
fn cookies(head: &str) -> String {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| value.split(';').next())
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("; ")
}

/// Signs in with a link of the owner. Returns the address of the pages and
/// the cookie of the session.
pub(super) fn sign_in(socket: &Path) -> Result<(String, String)> {
    let answer = ask(socket, &serde_json::json!({"kind": "ui_link"}))?;
    let link = answer["link"]
        .as_str()
        .context("the daemon gave no sign-in link")?;
    let (address, path) = split(link)?;
    let (head, _) = get(address, path, None)?;
    let cookie = cookies(&head);
    if cookie.is_empty() {
        bail!("the sign-in set no cookie: {head}");
    }
    Ok((address.to_owned(), cookie))
}

/// The page of `tab`. Fails when the owner is not signed in.
fn page(address: &str, cookie: &str, tab: &str) -> Result<String> {
    let (head, body) = get(address, &format!("/workspace?tab={tab}"), Some(cookie))?;
    if !head
        .lines()
        .next()
        .is_some_and(|line| line.contains(" 200"))
    {
        bail!("the {tab} tab failed: {head}");
    }
    Ok(body)
}

/// Gets each tab once on a library of `size` skills and `size` scripts, and
/// reports the counters of each view.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    size: u32,
    args: &SqlArgs,
) -> Result<()> {
    seed_skills(root, home, size)?;
    scripts::seed(root, home, size)?;
    seed_plans(root, home, PLAN_TURNS)?;
    let daemon = serve(lg_bin, home, log, &config()?)?;
    let socket = home.join("lg.sock");
    scripts::vetted(&socket)?;
    let (address, cookie) = sign_in(&socket)?;
    // The first view of a session opens what each later one reuses.
    page(&address, &cookie, TABS[0])?;

    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: the workspace page of {size} kept skills and {size} kept scripts\n\n\
         `cargo xtask profile sql --workspace {size}`. Each view is one `GET /workspace` over HTTP.\n\n\
         | tab | statements | VM steps | full-scan steps | sorts | autoindex rows |\n\
         |---|---:|---:|---:|---:|---:|"
    )?;
    let mut phases = String::new();
    let mut pages = String::new();
    for tab in TABS {
        let before = snapshot(&socket)?;
        let html = page(&address, &cookie, tab)?;
        let after = snapshot(&socket)?;
        if !html.contains("id=\"tabs\"") {
            bail!("the {tab} tab shows no tabs");
        }
        let ran = rows(&before, &after);
        let runs: u64 = ran.iter().map(|row| row.runs).sum();
        let [steps, scans, sorts, auto] =
            std::array::from_fn(|n| ran.iter().map(|row| row.counters[n]).sum::<u64>());
        writeln!(
            report,
            "| {tab} | {runs} | {steps} | {scans} | {sorts} | {auto} |"
        )?;
        if SHOWN.contains(&tab) {
            phase(&mut phases, &format!("View the {tab} tab"), &before, &after)?;
        }
        writeln!(pages, "<!-- {tab} -->\n{html}")?;
    }
    daemon.stop()?;
    write!(report, "\n{phases}")?;
    if let Some(path) = &args.answers {
        fs::write_string(root.join(path), &pages)?;
    }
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
    fn a_link_splits_into_its_address_and_path() {
        assert_eq!(
            split("http://127.0.0.1:3004/login?token=a").unwrap(),
            ("127.0.0.1:3004", "/login?token=a")
        );
        assert!(split("https://127.0.0.1/login").is_err());
        assert!(split("http://127.0.0.1:3004").is_err());
    }

    #[test]
    fn the_cookies_of_a_head_make_one_value() {
        let head = "HTTP/1.0 303 See Other\r\nSet-Cookie: id=1; Path=/; HttpOnly\r\n\
                    content-length: 0\r\nset-cookie: csrf=2";
        assert_eq!(cookies(head), "id=1; csrf=2");
        assert_eq!(cookies("HTTP/1.0 200 OK"), "");
    }
}
