# ADR: The owner sees what the assistant reads

## Status

Proposed, 2026-12-16, by the Nova persona run. It waits for Mark.

## Context

ADR 0063 put off a browser. `web_fetch` runs no JavaScript, so a page
that a script builds comes back with almost no text. The ADR keeps a
fetch log instead: one row per page, with the time, the host of the
final URL and the reason it was thin. Its second step, a `browse` tool,
is due once more than about 5% of the pages of two weeks are thin.

Only the assistant reads those counts, through `web_fetch_stats`, and
only when it thinks to. The owner pays for the step-2 decision but never
sees the number that makes it. The owner also never sees which sites the
assistant leans on, or which sites fail it every time.

## Decision

- **One read.** A new owner read, `Request::Sources { days }`, answers
  with `Response::Sources { now_ms, days, partial, sources }`. Fourteen
  days by default, the window of ADR 0063, and ninety at most.
- **The hosts.** One row for each host of the window: its pages, its thin
  pages and its newest page. The hosts with the most pages come first.
  The answer lists forty hosts at most and counts the rest. A host is
  `mostly_thin` when more than half of its pages came back thin.
- **The verdict.** Fewer than 20 pages give `too_few`. Otherwise more
  than one thin page in twenty gives `browser`, and the rest give
  `enough`. The advice line names the share and, for `browser`, up to
  three hosts that are mostly thin. The thin reasons follow, most first.
- **One verdict.** The `fetches` view of `run_log` reads the same
  fourteen days by default and carries the same verdict. So the assistant
  and the page answer "do we need a browser?" alike (issue #550).
- **It changes nothing.** The read adds no tool and turns no browser on.
  Step 2 of ADR 0063 stays a decision for Mark, now with a number in
  front of him.
- **The store read.** `SqliteStores::fetch_reads` walks the rows of the
  window once from the `fetch_log_at` index, and counts the hosts and the
  thin reasons together (ADR `sql-profiling`).
  `SqliteStores::fetch_log_reach` reads the rows of the log and its
  oldest time from the two ends of its ids, with no scan. The log keeps
  the newest 5,000 rows. When it is full and its oldest row is in the
  window, the answer sets `partial`.
- **The kernel.** `littleguy-core::sources` holds the verdict, the order
  and the advice. `formal/verus/src/sources.rs` proves `verdict` and
  `mostly_thin`: no verdict under 20 pages, a browser exactly when the
  thin pages times twenty pass the pages, never a browser with no thin
  page, and mostly thin exactly past half. The bodies divide, so no
  product can overflow. Property tests check the verdict against the
  product and that the tally keeps every page and every host. The advice
  shows the share with one decimal, as `run_log` does. A share over 5%
  that rounds to 5.0% reads "just over 5%", so the number never
  contradicts the verdict (#549).
- **The feature.** `sources`, on by default, needs `self-debug`, which
  keeps the log, and `web`, which reads the pages. A build without it
  answers that the sources are off and has no Sources page. With
  `[tools] web_fetch` off, `[tools] runs` off or the memory off, no page
  reaches the log, and the read answers off with the switch to turn on.
- **The surfaces.** `lg sources [--days N]`, and `/sources` on the
  loopback pages, linked from Manage, with windows of 7, 14, 30 and 90
  days. A host is outside text. The page shows it escaped, in `code`,
  and links nowhere.

## Consequences

- The owner can answer "do we need a browser?" from a page, and see the
  hosts that a browser would fix.
- The log counts `web_fetch` pages only. A page that an MCP server or a
  `run_code` call reads does not count.
- A row holds no path, so the page cannot say which page of a host was
  thin. That keeps the privacy of ADR 0063.
- The 20-page floor keeps a quiet week from a verdict on two pages.
