# ADR 0063: Thin pages before a browser

## Status

Accepted, 2026-12-06. Milestone M5.18. Mark asked on 2026-12-05 whether
the agents need Servo beyond `web_fetch`, and agreed to measure first.
Step 2 is proposed, and waits for the numbers of step 1.

## Context

`web_fetch` reads a page with reqwest. It runs no JavaScript. A page that
a script builds in the browser, such as a Notion page or a single-page
app, answers 200 with almost no text. The run log counts that fetch as a
success, so `failed_attempts` never shows it. Nobody knows how often it
happens.

A browser engine would fix those pages. It also costs a lot: about 250 MB
for headless Chromium, a JavaScript engine that runs untrusted code, and
a private-address guard that must cover every request of a page. Servo
would run that code inside `lg` itself, next to the model keys and the
database, with no sandbox. Most research targets, such as arXiv, Hacker
News, GitHub and docs sites, need no script at all. Login walls and bot
challenges stay closed to a headless browser too.

## Decision

**Step 1: measure and salvage (this milestone).**

- `web_fetch` names a thin page in its result: `thin` is `js_notice` (the
  text asks for JavaScript), `empty_root` (an empty app root such as
  `<div id="root"></div>`) or `little_text` (an HTML body of 20 KiB or
  more with under 200 characters of text). The kernel is
  `littleguy_tools::thin::assess`.
- A thin result also carries `embedded`: the description and title meta
  tags, JSON-LD and the Next.js data blob that the server sent anyway, at
  most 8,000 characters. The model reads that data, and learns that the
  text is not the page.
- `web_fetch` reports each page to a `FetchLog`. The daemon keeps one row
  per page in `fetch_log` of the memory store: the time, the host of the
  final URL and the thin reason. A row holds no path, no query and no
  text. The log keeps the newest 5,000 rows, and a tenant import does not
  copy it.
- `web_fetch_stats` counts the pages of a window, the thin share, the
  reasons and the hosts with the most thin pages. It reads only, and its
  hosts carry the `untrusted_input` label. It is on with `[tools] runs`,
  `web_fetch` and the memory, under the `self-debug` feature.

**Step 2: a `browse` tool, when more than about 5% of the pages of two
weeks are thin.** A `browse` cargo feature drives `chrome-headless-shell`
over CDP, one fresh process and profile per call. Every request of the
browser goes through a loopback egress proxy inside `lg`, which reuses
the proved `is_public` check and pins the checked addresses. The browser
resolves no name itself. A hosted reader, such as Jina Reader, is a
second engine of the same tool. Step 2 gets its own ADR, with a Verus
spec of the admit decision of the proxy.

## Consequences

- An owner asks "do you need a browser?", and the assistant answers with
  counts instead of a guess.
- A thin page costs a few more tokens, for `embedded`. A full page costs
  nothing more.
- `thin` is a heuristic. A short page with an empty `#app` element counts
  as thin, and a page that streams text in through a script may not. The
  counts are a signal for step 2, not a gate on any request.
- No critical invariant changes, so no new proof. The address guard of
  `web_fetch` stays as it is.

## Rejected

- **Servo now.** In-process untrusted JavaScript, a young crate (0.1.0 in
  April 2026) and a SpiderMonkey build on every `lg` build. Revisit when it
  runs content in a sandboxed process.
- **A browser before any numbers.** It adds 250 MB and a new attack
  surface for a gain that nobody has measured.
