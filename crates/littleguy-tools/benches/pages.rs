//! Instruction counts of the page kernels of `web_fetch` under callgrind
//! (ADR `profile-under-valgrind`).
//!
//! Each bench reads one synthetic page. The pages are built in the setup,
//! so their cost is not counted. Run them with `cargo xtask profile bench`.
#![expect(
    missing_docs,
    reason = "the gungraun macros generate undocumented modules"
)]
#![cfg_attr(
    target_os = "linux",
    expect(
        clippy::significant_drop_tightening,
        reason = "the gungraun macros on Linux hold a profiling lock to the end"
    )
)]

use std::fmt::Write as _;
use std::hint::black_box;

use gungraun::prelude::*;
use littleguy_tools::{html, thin};

/// An article of `paragraphs` paragraphs, with links, entities and a
/// table, as a news page or a blog post sends it.
fn article(paragraphs: usize) -> String {
    let mut page = String::from(
        "<!doctype html><html><head><title>A page</title>\
         <meta name=\"description\" content=\"An article &amp; more\">\
         <style>body { color: #333; }</style></head><body><main><article>",
    );
    for n in 0..paragraphs {
        let _ = write!(
            page,
            "<h2>Part {n}</h2><p>The <a href=\"/a/{n}\">quick</a> brown fox &mdash; \
             number&nbsp;{n} &lt;of many&gt; &#8212; jumps over the <em>lazy</em> dog. \
             It runs  and   runs, then rests.</p>\n<!-- a note -->\
             <table><tr><td>cell {n}</td><td>&#x263A;</td></tr></table>"
        );
    }
    page.push_str("</article></main></body></html>");
    page
}

/// A page of `scripts` inline scripts between short paragraphs, as an
/// app shell or an ad-heavy page sends it.
fn script_heavy(scripts: usize) -> String {
    let mut page = String::from("<html><head><title>Shell</title></head><body>");
    for n in 0..scripts {
        let _ = write!(
            page,
            "<script>window.__s{n} = {{ a: 1, b: \"<p>not text</p>\" }};</script>\
             <p>Line {n} of the page.</p>"
        );
    }
    page.push_str("</body></html>");
    page
}

/// A client-rendered page: an empty root, a notice and a data blob.
fn client_rendered() -> String {
    let blob = "{\"props\":{\"title\":\"x\"}}".repeat(400);
    format!(
        "<html><head><meta property=\"og:title\" content=\"An app\">\
         <script type=\"application/ld+json\">{{\"@type\":\"Thing\"}}</script></head>\
         <body><noscript>You need to enable JavaScript to run this app.</noscript>\
         <div id=\"root\"></div>\
         <script id=\"__NEXT_DATA__\" type=\"application/json\">{blob}</script></body></html>"
    )
}

#[library_benchmark]
#[bench::article_20(article(20))]
#[bench::article_200(article(200))]
#[bench::scripts_200(script_heavy(200))]
#[bench::client_rendered(client_rendered())]
fn to_text(page: String) -> String {
    black_box(html::to_text(black_box(&page)))
}

/// The page and its text, as `web_fetch` holds both before it assesses.
fn page_and_text(page: String) -> (String, String) {
    let text = html::to_text(&page);
    (page, text)
}

#[library_benchmark]
#[bench::article_200(args = (article(200)), setup = page_and_text)]
#[bench::client_rendered(args = (client_rendered()), setup = page_and_text)]
fn assess(input: (String, String)) -> Option<thin::Thin> {
    let (page, text) = input;
    black_box(thin::assess(black_box(&page), black_box(&text)))
}

#[library_benchmark]
#[bench::article_200(article(200))]
#[bench::client_rendered(client_rendered())]
fn salvage(page: String) -> String {
    black_box(thin::salvage(black_box(&page)))
}

library_benchmark_group!(name = pages, benchmarks = [to_text, assess, salvage]);

main!(library_benchmark_groups = pages);
