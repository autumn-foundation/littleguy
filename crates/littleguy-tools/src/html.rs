//! A small HTML to text pass for web pages.
//!
//! It is not a full parser. It drops scripts, styles and comments, turns
//! block tags into line breaks, decodes the common entities, and folds
//! white space and empty lines. That is enough for a model to read a page.

/// Tags whose content is not text for a reader.
const SKIPPED: [&str; 6] = ["script", "style", "noscript", "template", "svg", "iframe"];

/// Tags that start a new line.
const BLOCKS: [&str; 28] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "title",
];

/// Tags that also start a new line: tables and lists.
const ROWS: [&str; 5] = ["table", "tr", "ul", "td", "th"];

/// The readable text of `html`.
///
/// The pass reads each byte at most three times
/// ([`littleguy_core::tag_end`]). It allocates two buffers: the raw text
/// and the folded text. Callgrind found three costs in the older pass (ADR
/// `profile-under-valgrind`): a `String` for each tag name, a `String`
/// for each run of text, and a lower-case copy of the whole rest of the
/// page for each skipped element. The last one made a page of many
/// scripts quadratic.
#[must_use]
pub fn to_text(html: &str) -> String {
    let mut raw = String::with_capacity(html.len() / 2);
    // A byte order mark marks the encoding. It is not text.
    let mut rest = html.strip_prefix('\u{feff}').unwrap_or(html);
    while let Some(open) = rest.find('<') {
        decode_into(&mut raw, &rest[..open]);
        rest = &rest[open..];
        if let Some(body) = rest.strip_prefix("<!--") {
            rest = body.find("-->").map_or("", |end| &body[end + 3..]);
            continue;
        }
        // The scan starts after the `/` of a closing tag, at its name.
        let from = if rest.as_bytes().get(1) == Some(&b'/') {
            2
        } else {
            1
        };
        let Some(close) = tag_end(&rest.as_bytes()[from..]).map(|end| from + end) else {
            // A lone `<` is text. When a `>` follows, it is in a quoted
            // value, so the rest is one tag that does not end. Drop it.
            if !rest.contains('>') {
                decode_into(&mut raw, rest);
            }
            rest = "";
            break;
        };
        let tag = &rest[1..close];
        rest = &rest[close + 1..];
        let name = tag_name(tag);
        let closing = tag.starts_with('/');
        if !closing && is_one_of(name, &SKIPPED) && !tag.ends_with('/') {
            rest = skip_to_end(rest, name);
        } else if is_one_of(name, &BLOCKS) || is_one_of(name, &ROWS) {
            raw.push('\n');
        }
        // An inline tag adds nothing, so it never splits a word.
    }
    decode_into(&mut raw, rest);
    fold(&raw)
}

/// The name of a tag body such as `/div class="x"`, in its own case. The
/// callers compare it with [`str::eq_ignore_ascii_case`], so it needs no
/// lower-case copy.
fn tag_name(tag: &str) -> &str {
    let tag = tag.trim_start_matches('/');
    let end = tag
        .bytes()
        .position(|b| !b.is_ascii_alphanumeric())
        .unwrap_or(tag.len());
    &tag[..end]
}

/// Whether `name` is one of the lower-case `names`, in any case.
fn is_one_of(name: &str, names: &[&str]) -> bool {
    names.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// The text after the closing tag of `name`, or nothing when it is missing.
///
/// The search compares each `</` with `name` in any case. It reads the
/// text once and copies nothing.
fn skip_to_end<'a>(rest: &'a str, name: &str) -> &'a str {
    let bytes = rest.as_bytes();
    rest.match_indices("</")
        .map(|(start, _)| start)
        .find(|start| {
            bytes
                .get(start + 2..start + 2 + name.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(name.as_bytes()))
        })
        .map_or("", |start| {
            let after = &rest[start + 2..];
            tag_end(after.as_bytes()).map_or("", |end| &after[end + 1..])
        })
}

/// The index in `tag` of the `>` that ends it, outside a quoted value.
/// `tag` starts as [`littleguy_core::tag_end::tag_end`] says.
/// `None` when no `>` ends the tag. The scan reads `tag` once
/// ([`littleguy_core::tag_end`]).
pub(crate) const fn tag_end(tag: &[u8]) -> Option<usize> {
    littleguy_core::tag_end::tag_end(tag)
}

/// Folds each line to single spaces, and drops the empty lines. It writes
/// each word straight into the result, with no buffer for each line.
fn fold(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(first);
        for word in words {
            out.push(' ');
            out.push_str(word);
        }
    }
    out
}

/// Decodes the named entities that pages use most, and numeric ones.
#[must_use]
pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    decode_into(&mut out, text);
    out
}

/// Decodes `text` as [`decode`] does, onto the end of `out`.
fn decode_into(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        // An entity is short, so the `;` is looked for in the next bytes
        // only. A search of the whole rest would make text with many `&`
        // quadratic.
        let entity = rest
            .bytes()
            .take(11)
            .position(|b| b == b';')
            .and_then(|end| entity(&rest[1..end]).map(|c| (c, end)));
        if let Some((c, end)) = entity {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
}

/// The character of the entity `name`, without its `&` and `;`.
fn entity(name: &str) -> Option<char> {
    let numeric = name.strip_prefix('#').and_then(|number| {
        number
            .strip_prefix(['x', 'X'])
            .map_or_else(
                || number.parse().ok(),
                |hex| u32::from_str_radix(hex, 16).ok(),
            )
            .and_then(char::from_u32)
    });
    numeric.or(match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        "mdash" => Some('—'),
        "ndash" => Some('–'),
        "hellip" => Some('…'),
        "rsquo" => Some('’'),
        "lsquo" => Some('‘'),
        "rdquo" => Some('”'),
        "ldquo" => Some('“'),
        "copy" => Some('©'),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// A byte order mark marks the encoding. It is not text.
    #[test]
    fn a_leading_byte_order_mark_is_not_text() {
        assert_eq!(to_text("\u{feff}<p>Tea</p>"), "Tea");
        assert_eq!(to_text("\u{feff}Tea"), "Tea");
        assert_eq!(to_text("<p>Tea\u{feff}cake</p>"), "Tea\u{feff}cake");
    }

    #[test]
    fn a_page_becomes_lines_of_text() {
        let page = "<html><head><title>Tea &amp; cake</title>\
            <style>body { color: red }</style>\
            <script>alert('<p>no</p>')</script></head>\
            <body><h1>Menu</h1><p>Green <b>tea</b>,\n   black tea.</p>\
            <!-- a <p>hidden</p> note --><ul><li>one</li><li>two&nbsp;&#x1F375;</li></ul>\
            <SCRIPT type=x>bad()</SCRIPT>end</body></html>";
        assert_eq!(
            to_text(page),
            "Tea & cake\nMenu\nGreen tea,\nblack tea.\none\ntwo 🍵\nend"
        );
    }

    #[test]
    fn broken_markup_keeps_its_text() {
        assert_eq!(to_text("a < b and c"), "a < b and c");
        assert_eq!(to_text("x<script>never closed"), "x");
        assert_eq!(to_text("x<!-- never closed"), "x");
        assert_eq!(to_text("<br/>a<br />b"), "a\nb");
    }

    #[test]
    fn a_quoted_gt_stays_in_its_tag() {
        // Issue 177: a `>` in a quoted value does not end the tag.
        assert_eq!(to_text("<a title=\"x > y\">link</a> end"), "link end");
        assert_eq!(to_text("<img alt='a>b' src=x>text"), "text");
        assert_eq!(to_text("<p data-x=\"<b>\">one</p>"), "one");
        assert_eq!(
            to_text("<script data-x=\"a>b\">bad()</script>ok"),
            "ok",
            "the skip starts after the whole tag"
        );
        assert_eq!(to_text("<script>x()</script data-x=\">\">ok"), "ok");
    }

    #[test]
    fn a_quote_opens_a_value_only_after_equals() {
        // The text is the same as before issue 177.
        assert_eq!(to_text("it's a < b don't <p>x</p>"), "it's a x");
        assert_eq!(to_text("<a x=y\"z>w\"</a>"), "w\"");
        assert_eq!(to_text("<a=\"b>c\">"), "c\">");
    }

    #[test]
    fn an_open_quote_ends_at_its_first_gt() {
        // The text is the same as before issue 177.
        assert_eq!(to_text("<a title=\"open>text"), "text");
        assert_eq!(to_text("<a x=\"a>b\" y='c>text"), "text");
        assert_eq!(
            to_text("<a title=\"never closed"),
            "<a title=\"never closed"
        );
    }

    #[test]
    fn a_closing_tag_reads_its_name_as_a_name() {
        // `=` in a tag name opens no value, in a closing tag too.
        assert_eq!(to_text("</a=\"b>c\">x"), "c\">x");
        assert_eq!(to_text("<script>x()</script=\"a>b\">ok"), "b\">ok");
    }

    #[test]
    fn a_tag_that_never_ends_is_dropped() {
        // Each `>` after the `<` is in a quoted value, so the rest is the tag.
        assert_eq!(
            to_text("<p>ok</p><a onclick=\"if(a>b)x()\" title=\"open"),
            "ok"
        );
        assert_eq!(to_text("ok<a x=\">\""), "ok");
    }

    #[test]
    fn open_quotes_keep_the_pass_linear() {
        let started = std::time::Instant::now();
        for unit in ["<a x=\"", "<a x='>", "<a x=\">\"", "<a x=\"' y='>"] {
            let page = unit.repeat(1024 * 1024 / unit.len());
            let _ = to_text(&page);
        }
        let page = format!("<a x=\"><b y='>{}", "<p>".repeat(300_000));
        assert_eq!(to_text(&page), "");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn entities_decode_and_unknown_ones_stay() {
        assert_eq!(
            decode("&lt;a&gt; &quot;b&quot; &#39;c&#39;"),
            "<a> \"b\" 'c'"
        );
        assert_eq!(
            decode("&bogus; & &#xZZ; &#99999999;"),
            "&bogus; & &#xZZ; &#99999999;"
        );
        assert_eq!(decode("R&amp;D &mdash; ok&hellip;"), "R&D — ok…");
    }

    #[test]
    fn many_ampersands_decode_in_one_pass() {
        let started = std::time::Instant::now();
        let text = "&".repeat(1024 * 1024);
        assert_eq!(decode(&text), text);
        assert_eq!(to_text(&text), text);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn many_scripts_skip_in_one_pass() {
        // Each skip lower-cased the rest of the page before the profile, so
        // this page took minutes.
        let started = std::time::Instant::now();
        let page = "<script>x()</script><p>a</p>".repeat(50_000);
        assert_eq!(to_text(&page), vec!["a"; 50_000].join("\n"));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
    }

    /// The pass before the profile (ADR `profile-under-valgrind`). The
    /// property below holds the new pass to its output. `PIECES` holds no
    /// `>` in a quoted value, where the two passes differ (issue 177).
    mod before {
        use super::super::{BLOCKS, ROWS, SKIPPED, decode};

        pub fn to_text(html: &str) -> String {
            let mut raw = String::new();
            let mut rest = html;
            while let Some(open) = rest.find('<') {
                raw.push_str(&decode(&rest[..open]));
                rest = &rest[open..];
                if let Some(body) = rest.strip_prefix("<!--") {
                    rest = body.find("-->").map_or("", |end| &body[end + 3..]);
                    continue;
                }
                let Some(close) = rest.find('>') else {
                    raw.push_str(&decode(rest));
                    rest = "";
                    break;
                };
                let tag = &rest[1..close];
                rest = &rest[close + 1..];
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if !tag.starts_with('/') && SKIPPED.contains(&name.as_str()) && !tag.ends_with('/')
                {
                    let lower = rest.to_ascii_lowercase();
                    let needle = format!("</{name}");
                    rest = lower.find(&needle).map_or("", |start| {
                        let after = &rest[start..];
                        after.find('>').map_or("", |end| &after[end + 1..])
                    });
                } else if BLOCKS.contains(&name.as_str()) || ROWS.contains(&name.as_str()) {
                    raw.push('\n');
                }
            }
            raw.push_str(&decode(rest));
            raw.lines()
                .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        }
    }

    /// The pieces of the pages that the property builds: tags in mixed
    /// case, broken tags, comments, entities, and white space of each kind.
    const PIECES: [&str; 30] = [
        "<script>",
        "</SCRIPT>",
        "<Script type=x>",
        "</scrip",
        "<style>",
        "</style >",
        "<svg/>",
        "<p>",
        "</P>",
        "<br/>",
        "<div class=\"a\">",
        "<td>",
        "<b>",
        "</b>",
        "<!--",
        "-->",
        "<",
        ">",
        "</",
        "&amp;",
        "&#x1F375;",
        "&nbsp;",
        "&",
        ";",
        "word",
        "é",
        " ",
        "\n",
        "\r\n",
        "\u{a0}\u{2028}\t",
    ];

    proptest! {
        #[test]
        fn the_pass_matches_the_pass_before_the_profile(
            pieces in proptest::collection::vec(0..PIECES.len(), 0..60)
        ) {
            let page: String = pieces.into_iter().map(|n| PIECES[n]).collect();
            prop_assert_eq!(to_text(&page), before::to_text(&page));
        }

        #[test]
        fn any_input_converts_without_a_panic(page in ".{0,200}") {
            let _ = to_text(&page);
        }

        #[test]
        fn a_quoted_value_never_reaches_the_text(
            value in "[a-z <>/=']{0,20}",
            single in "[a-z <>/=\"]{0,20}",
        ) {
            let page = format!("<a title=\"{value}\" alt='{single}'>word</a>");
            prop_assert_eq!(to_text(&page), "word");
        }

        #[test]
        fn plain_text_survives(words in proptest::collection::vec("[a-z]{1,8}", 1..10)) {
            let text = words.join(" ");
            prop_assert_eq!(to_text(&text), text);
        }
    }
}
