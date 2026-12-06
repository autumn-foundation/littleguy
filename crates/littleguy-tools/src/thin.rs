//! Pages that come back thin: the server sends little text, because a
//! script builds the page in the browser (ADR 0063).
//!
//! `web_fetch` runs no script. A client-rendered page therefore answers 200
//! with almost no text, and the fetch looks like a success. [`assess`] names
//! such a page, so the model knows that the text is not the page, and the
//! run log can count how often it happens. [`salvage`] keeps what the
//! server sent anyway: the description and title meta tags, JSON-LD, and
//! the data blob of a Next.js page.

/// A page with fewer characters of text than this can be thin.
pub const THIN_CHARS: usize = 200;

/// A page with a notice that asks for JavaScript is thin below this many
/// characters. A long article that mentions JavaScript is not.
pub const NOTICE_CHARS: usize = 1_000;

/// An HTML body of at least this many bytes with almost no text is thin.
pub const BIG_HTML_BYTES: usize = 20 * 1024;

/// The most characters of salvaged text that a fetch returns.
pub const MAX_EMBEDDED_CHARS: usize = 8_000;

/// The ids of the empty element that a client-rendered app fills.
const APP_ROOTS: [&str; 5] = ["root", "app", "__next", "__nuxt", "___gatsby"];

/// The words of a notice that asks the reader to turn JavaScript on.
const NOTICES: [&str; 5] = [
    "enable javascript",
    "javascript is required",
    "javascript is disabled",
    "requires javascript",
    "javascript to run this app",
];

/// The meta tags whose content describes a page.
const META_KEYS: [&str; 5] = [
    "description",
    "og:title",
    "og:description",
    "twitter:title",
    "twitter:description",
];

/// Why a page counts as thin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thin {
    /// The text asks the reader to turn JavaScript on.
    JsNotice,
    /// The page holds an empty app root, such as `<div id="root"></div>`.
    EmptyRoot,
    /// A large HTML body yields almost no text.
    LittleText,
}

impl Thin {
    /// The name of the reason, as the tool result and the run log carry it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::JsNotice => "js_notice",
            Self::EmptyRoot => "empty_root",
            Self::LittleText => "little_text",
        }
    }
}

/// Why the page `html`, whose readable text is `text`, is thin. `None` when
/// the text looks like the page.
#[must_use]
pub fn assess(html: &str, text: &str) -> Option<Thin> {
    let chars = text.chars().count();
    if chars < NOTICE_CHARS {
        let lower = text.to_ascii_lowercase();
        // The text drops `<noscript>`, and a notice often sits there.
        let html = html.to_ascii_lowercase();
        if has_notice(&lower) || noscripts(&html).into_iter().any(has_notice) {
            return Some(Thin::JsNotice);
        }
    }
    if chars >= THIN_CHARS {
        return None;
    }
    if has_empty_root(&html.to_ascii_lowercase()) {
        return Some(Thin::EmptyRoot);
    }
    (html.len() >= BIG_HTML_BYTES).then_some(Thin::LittleText)
}

/// Whether the lower-case `text` asks the reader to turn JavaScript on.
fn has_notice(text: &str) -> bool {
    NOTICES.iter().any(|notice| text.contains(notice))
}

/// The body of each `<noscript>` element of the lower-case `html`.
///
/// Each search starts after the last body, so the bodies never overlap
/// and the whole pass reads `html` once. A page can hold many open tags
/// with no close.
fn noscripts(html: &str) -> Vec<&str> {
    let mut bodies = Vec::new();
    let mut from = 0;
    while let Some(at) = html[from..].find("<noscript").map(|at| from + at) {
        let Some(start) = html[at..].find('>').map(|end| at + end + 1) else {
            break;
        };
        let end = html[start..]
            .find("</noscript")
            .map_or(html.len(), |end| start + end);
        bodies.push(&html[start..end]);
        from = end;
    }
    bodies
}

/// Whether the lower-case `html` holds an app root with nothing in it.
fn has_empty_root(html: &str) -> bool {
    APP_ROOTS.iter().any(|id| {
        [format!("id=\"{id}\""), format!("id='{id}'")]
            .iter()
            .any(|needle| holds_empty(html, needle))
    })
}

/// Whether an element of `html` whose start tag holds `needle` is empty.
/// Each search starts after the last tag, so `html` is read once.
fn holds_empty(html: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(at) = html[from..].find(needle).map(|at| from + at) {
        let Some(after) = html[at..].find('>').map(|end| at + end + 1) else {
            return false;
        };
        if html[after..].trim_start().starts_with("</") {
            return true;
        }
        from = after;
    }
    false
}

/// The text that the server put in `html` for machines: description and
/// title meta tags, JSON-LD, and the Next.js data blob. At most
/// [`MAX_EMBEDDED_CHARS`] characters. Empty when there is none.
#[must_use]
pub fn salvage(html: &str) -> String {
    let mut lines = Vec::new();
    for tag in tags(html, "meta") {
        let key = attr(tag, "name").or_else(|| attr(tag, "property"));
        if let (Some(key), Some(content)) = (key, attr(tag, "content")) {
            let key = key.to_ascii_lowercase();
            let content = crate::html::decode(content.trim());
            if META_KEYS.contains(&key.as_str()) && !content.is_empty() {
                lines.push(format!("{key}: {content}"));
            }
        }
    }
    for (tag, body) in scripts(html) {
        let kind = attr(tag, "type").map(str::to_ascii_lowercase);
        let label = if kind.as_deref() == Some("application/ld+json") {
            "json-ld"
        } else if attr(tag, "id") == Some("__NEXT_DATA__") {
            "next-data"
        } else {
            continue;
        };
        let body = body.trim();
        if !body.is_empty() {
            lines.push(format!("{label}: {body}"));
        }
    }
    crate::clip(&lines.join("\n"), MAX_EMBEDDED_CHARS).0
}

/// The attribute text of each start tag `name` in `html`, such as
/// `name="description" content="x"` for `<meta name="description" content="x">`.
fn tags<'a>(html: &'a str, name: &str) -> Vec<&'a str> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{name}");
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(&open).map(|at| from + at) {
        let after = at + open.len();
        from = after;
        let boundary = lower[after..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_whitespace() || c == '>' || c == '/');
        if !boundary {
            continue;
        }
        // With no `>` left, no later tag can close either.
        let Some(end) = html[after..].find('>') else {
            break;
        };
        found.push(html[after..after + end].trim_end_matches('/'));
        from = after + end;
    }
    found
}

/// Each script of `html`: the attribute text of its start tag and its body.
fn scripts(html: &str) -> Vec<(&str, &str)> {
    let lower = html.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<script").map(|at| from + at) {
        let after = at + "<script".len();
        let Some(end) = html[after..].find('>').map(|end| after + end) else {
            break;
        };
        let body_start = end + 1;
        let Some(close) = lower[body_start..]
            .find("</script")
            .map(|close| body_start + close)
        else {
            break;
        };
        found.push((&html[after..end], &html[body_start..close]));
        from = close;
    }
    found
}

/// The value of the attribute `name` in the attribute text `tag`. It reads
/// quoted values only, and matches the name without regard to case.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{name}=");
    lower.match_indices(&needle).find_map(|(at, _)| {
        let starts_word = at == 0
            || lower[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_whitespace());
        if !starts_word {
            return None;
        }
        let rest = &tag[at + needle.len()..];
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let value = &rest[1..];
        value.find(quote).map(|end| &value[..end])
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::html::to_text;

    fn assess_page(html: &str) -> Option<Thin> {
        assess(html, &to_text(html))
    }

    #[test]
    fn an_empty_app_root_is_thin() {
        let page = "<html><head><title>App</title></head>\
            <body><div id=\"root\"></div><script src=\"/main.js\"></script></body></html>";
        assert_eq!(assess_page(page), Some(Thin::EmptyRoot));
        let next = "<body><div id='__next'>\n  </div></body>";
        assert_eq!(assess_page(next), Some(Thin::EmptyRoot));
    }

    #[test]
    fn a_notice_that_asks_for_javascript_is_thin() {
        let page =
            "<body><noscript>x</noscript><p>Please enable JavaScript to continue.</p></body>";
        assert_eq!(assess_page(page), Some(Thin::JsNotice));
    }

    #[test]
    fn a_notice_inside_noscript_is_thin() {
        let page = "<body><div id=\"main-app\"></div>\
            <noscript>You need to enable JavaScript to run this app.</noscript></body>";
        assert_eq!(to_text(page), "");
        assert_eq!(assess_page(page), Some(Thin::JsNotice));
        let words = "Green tea comes from the leaves of Camellia sinensis. ".repeat(20);
        let long = format!("<p>{words}</p><noscript>Please enable JavaScript.</noscript>");
        assert_eq!(
            assess_page(&long),
            None,
            "a long page with a notice is a page"
        );
    }

    #[test]
    fn a_big_body_with_little_text_is_thin() {
        let page = format!(
            "<html><head><style>{}</style></head><body><p>Loading</p></body></html>",
            "a{color:red}".repeat(BIG_HTML_BYTES / 10)
        );
        assert_eq!(assess_page(&page), Some(Thin::LittleText));
    }

    #[test]
    fn a_real_article_is_not_thin() {
        let words = "Green tea comes from the leaves of Camellia sinensis. ".repeat(10);
        let page = format!("<body><div id=\"root\"><article><p>{words}</p></article></div></body>");
        assert_eq!(assess_page(&page), None);
        let long = format!(
            "<body><p>{words}{words}</p><p>Some pages ask you to enable JavaScript.</p></body>"
        );
        assert_eq!(
            assess_page(&long),
            None,
            "a long article may mention JavaScript"
        );
    }

    #[test]
    fn a_short_plain_page_is_not_thin() {
        assert_eq!(assess_page("<p>Gone.</p>"), None);
        assert_eq!(assess_page("<div id=\"root\"><p>Hi</p></div>"), None);
        assert_eq!(assess_page("<div id=\"rooted\"></div>"), None);
    }

    #[test]
    fn salvage_keeps_meta_json_ld_and_next_data() {
        let page = "<head>\
            <meta charset=\"utf-8\">\
            <META NAME=\"Description\" CONTENT=\"Tea &amp; cake\">\
            <meta property='og:title' content='Menu' />\
            <meta name=\"viewport\" content=\"width=device-width\">\
            <script type=\"application/ld+json\">{\"@type\":\"Article\"}</script>\
            <script>track()</script>\
            <script id=\"__NEXT_DATA__\" type=\"application/json\">{\"props\":1}</script>\
            </head><body><div id=\"__next\"></div></body>";
        assert_eq!(
            salvage(page),
            "description: Tea & cake\nog:title: Menu\n\
             json-ld: {\"@type\":\"Article\"}\nnext-data: {\"props\":1}"
        );
    }

    #[test]
    fn salvage_is_empty_without_embedded_data() {
        assert_eq!(salvage("<p>plain</p><script>x()</script>"), "");
        assert_eq!(salvage("<meta name=\"description\" content=\"\">"), "");
        assert_eq!(
            salvage("<metadata name=\"description\" content=\"no\">"),
            ""
        );
        assert_eq!(salvage("<script type=\"application/ld+json\">{}"), "");
    }

    #[test]
    fn salvage_is_capped() {
        let blob = "x".repeat(MAX_EMBEDDED_CHARS * 2);
        let page = format!("<script id=\"__NEXT_DATA__\">{blob}</script>");
        assert_eq!(salvage(&page).chars().count(), MAX_EMBEDDED_CHARS);
    }

    #[test]
    fn attributes_match_whole_names() {
        assert_eq!(attr(" data-name=\"x\" name=\"y\"", "name"), Some("y"));
        assert_eq!(
            attr(" name=y", "name"),
            None,
            "an unquoted value is not read"
        );
        assert_eq!(attr(" name=\"open", "name"), None);
    }

    #[test]
    fn many_open_tags_take_one_pass() {
        let started = std::time::Instant::now();
        let amps = format!(
            "<meta name=\"description\" content=\"{}\"><div id=\"root\"></div>",
            "&".repeat(1024 * 1024)
        );
        assert_eq!(assess_page(&amps), Some(Thin::EmptyRoot));
        assert_eq!(salvage(&amps).chars().count(), MAX_EMBEDDED_CHARS);
        for unit in ["<noscript>", "<div id=\"root\"", "<meta name=\"x\""] {
            let page = unit.repeat(1024 * 1024 / unit.len());
            let _ = assess_page(&page);
            let _ = salvage(&page);
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
    }

    proptest! {
        #[test]
        fn any_input_assesses_and_salvages_without_a_panic(page in ".{0,300}") {
            let _ = assess_page(&page);
            prop_assert!(salvage(&page).chars().count() <= MAX_EMBEDDED_CHARS);
        }

        #[test]
        fn a_thin_page_has_short_text(page in "(<div id=\"root\">|</div>|<p>|[a-z ]{0,40}){0,40}") {
            let text = to_text(&page);
            if assess(&page, &text).is_some() {
                prop_assert!(text.chars().count() < NOTICE_CHARS);
            }
        }
    }
}
