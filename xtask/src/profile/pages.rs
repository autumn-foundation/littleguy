//! The pages phase of `cargo xtask profile daemon --pages N`: a browser
//! tab of the owner, without the browser.
//!
//! It signs in with the link of `lg ui`, opens the chat, and polls as an
//! open tab does each minute: the news of the chat tab, and the unread
//! badge of a tab on any other page.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};

use smop::prelude::*;

/// The requests that one visit makes, each with its label and the handler
/// that answers it. The summary prints the cost of one request in the
/// handler, which leaves out the middleware of autumn-web.
const PAGES: [(&str, &str); 3] = [
    (
        "chat page",
        "<lg::web::pages::index as axum::handler::Handler<",
    ),
    (
        "news poll",
        "<lg::web::pages::unread::news as axum::handler::Handler<",
    ),
    (
        "badge poll",
        "<lg::web::pages::unread::unread as axum::handler::Handler<",
    ),
];

/// The hash of an asset for its `integrity`. autumn-web computes it once
/// for the life of the daemon, at the first page. Valgrind runs it in
/// software, so it would hide the cost of a page (`docs/profiling.md`).
const ASSET_HASH: &str = "autumn_web::assets::plugin::sri_sha384 ";

/// `config` with a port that is free now for its pages. The link of
/// `lg ui` names the port of the config, so port 0 gives no link that a
/// tab can open.
pub fn at_a_free_port(config: &str) -> Result<String> {
    let free = TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .context("finding a free port")?;
    Ok(config.replace("127.0.0.1:0", &free.to_string()))
}

/// The address, the path and the query of an `http` link.
fn split_link(link: &str) -> Option<(&str, &str)> {
    let rest = link.strip_prefix("http://")?;
    let at = rest.find('/')?;
    Some(rest.split_at(at))
}

/// The first `http` link of `text`.
fn link_in(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|word| word.starts_with("http://"))
}

/// The path of the news poll that the chat page `html` holds: its values
/// are a JSON object of strings in the `hx-vals` of the poller. A script of
/// the page adds `hidden`.
fn news_path(html: &str) -> Result<String> {
    let poller = html
        .split_once("hx-get=\"/chat/news\"")
        .and_then(|(_, rest)| rest.split_once("hx-vals=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(vals, _)| vals.replace("&quot;", "\""))
        .context("the chat page has no news poller")?;
    let vals: BTreeMap<String, String> =
        serde_json::from_str(&poller).context("reading the values of the news poller")?;
    // Each value is digits and commas, so none needs an escape.
    let query: Vec<String> = vals
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    Ok(format!("/chat/news?{}&hidden=0", query.join("&")))
}

/// A browser session on the pages at `address`.
pub struct Tab {
    address: String,
    cookies: BTreeMap<String, String>,
}

impl Tab {
    /// Signs in with the link in `answer`, what `lg ui` printed.
    pub fn sign_in(answer: &str) -> Result<Self> {
        let (address, path) = link_in(answer)
            .and_then(split_link)
            .with_context(|| format!("`lg ui` printed no link: {answer}"))?;
        let mut tab = Self {
            address: address.to_owned(),
            cookies: BTreeMap::new(),
        };
        // The answer redirects to the chat, which the first visit opens.
        tab.get(path, 303)?;
        Ok(tab)
    }

    /// Opens the chat, then polls once as this tab and once as a tab on
    /// another page.
    pub fn visit(&mut self) -> Result<()> {
        let chat = self.get("/", 200)?;
        self.get(&news_path(&chat)?, 200)?;
        self.get("/chat/unread", 200)?;
        Ok(())
    }

    /// The body of the answer to a GET of `path`, or an error when its
    /// status is not `status`. It keeps the cookies.
    fn get(&mut self, path: &str, status: u16) -> Result<String> {
        let cookies: Vec<String> = self
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let mut stream = TcpStream::connect(&self.address)
            .with_context(|| format!("connecting to {}", self.address))?;
        // HTTP/1.0 closes the connection after the answer, with no chunks.
        write!(
            stream,
            "GET {path} HTTP/1.0\r\nHost: {}\r\nCookie: {}\r\n\r\n",
            self.address,
            cookies.join("; ")
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        let (head, body) = answer
            .split_once("\r\n\r\n")
            .context("the answer has no head")?;
        if head.split_whitespace().nth(1) != Some(status.to_string().as_str()) {
            // The query of a sign-in link is a secret of this run.
            let page = path.split('?').next().unwrap_or(path);
            bail!(
                "GET {page} answered `{}`, not {status}",
                head.lines().next().unwrap_or_default()
            );
        }
        self.cookies.extend(set_cookies(head));
        Ok(body.to_owned())
    }
}

/// The cookies that the head of an answer sets.
fn set_cookies(head: &str) -> Vec<(String, String)> {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, cookie)| cookie.split(';').next()?.trim().split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// The lines of the summary on `pages` visits, one for each request of a
/// visit. Callgrind counts each poll of a handler as a call, so the visits
/// divide the cost. The chat page is the first page of the run, so its line
/// leaves out the [`ASSET_HASH`].
pub fn lines(tree: &str, pages: u32) -> Vec<String> {
    let hash = super::per_call(tree, ASSET_HASH).map_or(0, |(cost, _)| cost);
    PAGES
        .iter()
        .enumerate()
        .filter(|_| pages > 0)
        .filter_map(|(at, (label, name))| {
            let (cost, _) = super::per_call(tree, name)?;
            let once = if at == 0 { hash } else { 0 };
            Some(format!(
                "{label}: {} instructions each",
                cost.saturating_sub(once) / u64::from(pages)
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_of_lg_ui_gives_the_address_and_the_path() {
        let answer = "Open this link once:\nhttp://127.0.0.1:4567/login?token=ab\n";
        assert_eq!(
            link_in(answer).and_then(split_link),
            Some(("127.0.0.1:4567", "/login?token=ab"))
        );
        assert_eq!(link_in("the pages are off"), None);
    }

    #[test]
    fn the_pages_get_a_port_that_a_link_can_name() {
        let config = at_a_free_port(super::super::DAEMON_CONFIG).unwrap();
        assert!(config.contains("bind = \"127.0.0.1:"), "{config}");
        assert!(!config.contains("127.0.0.1:0\""), "{config}");
    }

    #[test]
    fn the_news_path_holds_the_values_of_the_poller() {
        let html = "<div id=\"news\" hidden hx-get=\"/chat/news\" hx-trigger=\"every 60s\" \
             hx-vals=\"{&quot;kept&quot;:&quot;0&quot;,&quot;tail&quot;:&quot;7,9&quot;,\
             &quot;turns&quot;:&quot;2&quot;}\" data-fresh=\"0\"></div>";
        assert_eq!(
            news_path(html).unwrap(),
            "/chat/news?kept=0&tail=7,9&turns=2&hidden=0"
        );
        assert!(news_path("<p>off</p>").is_err());
    }

    #[test]
    fn a_tab_keeps_the_cookies_of_an_answer() {
        let head = "HTTP/1.0 303 See Other\r\nset-cookie: lg.sid=a=b; HttpOnly; Path=/\r\n\
             location: /\r\nSet-Cookie: csrf=c";
        assert_eq!(
            set_cookies(head),
            [
                (String::from("lg.sid"), String::from("a=b")),
                (String::from("csrf"), String::from("c")),
            ]
        );
    }

    #[test]
    fn the_lines_divide_the_cost_of_a_handler_by_the_visits() {
        // The shape of `--tree=caller` in valgrind 3.22. A handler that
        // waits is polled more often than it is asked.
        let tree = "\
 9,000 ( 8.00%)  < /src/boxed.rs:<Pin<Box<..>> as Future>::poll (6x) [/lg]
 9,000 ( 8.00%)  *  /src/mod.rs:<lg::web::pages::unread::unread as axum::handler::Handler<(..), AppState>>::call::{closure#0} [/lg]
";
        assert_eq!(lines(tree, 3), ["badge poll: 3000 instructions each"]);
        // The first page hashes the assets once. That is no cost of a page.
        let first = "\
 9,000 ( 8.00%)  < /src/boxed.rs:<Pin<Box<..>> as Future>::poll (3x) [/lg]
 9,000 ( 8.00%)  *  /src/mod.rs:<lg::web::pages::index as axum::handler::Handler<(..), AppState>>::call::{closure#0} [/lg]

 6,000 ( 5.00%)  < /src/once.rs:<Once>::call (2x) [/lg]
 6,000 ( 5.00%)  *  /src/plugin.rs:autumn_web::assets::plugin::sri_sha384 [/lg]
";
        assert_eq!(lines(first, 3), ["chat page: 1000 instructions each"]);
        assert_eq!(lines(tree, 0), [] as [String; 0]);
        assert_eq!(lines("", 3), [] as [String; 0]);
    }
}
