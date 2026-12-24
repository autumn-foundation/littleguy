# ADR: Heartbeat news reaches a chat

## Status

Proposed, 2026-12-22, by the Nova persona run, for issue #42, which Mark
filed on 2026-11-15. It waits for Mark. It amends ADR 0021 (`deliver`)
and ADR 0006 (how the brief delivery knows its ticks).

## Context

A heartbeat that has news speaks in the web chat, and there it waits until
the owner opens the page. An owner who lives in Discord or Slack never
sees it. ADR 0021 left this for later, for one reason: the engine hands an
answer to the harness `Delivery` only when the profile sets `deliver`, and
a running assistant read its profile once per run. The engine now has
`Control::ReloadProfile`, and `lg` sends it after each start and each
reload. So a running assistant takes the flag, and nothing blocks the
issue.

The morning brief already writes to a chat user. It told its own ticks
apart by a flag, which the wake plan set when it armed a brief.

## Decision

- **A chat user in `deliver`.** `[heartbeat] deliver` takes `"web"`, the
  default, or a user in the form of `[brief] to`: `"discord:<id>"`,
  `"slack:<id>"` or a bare Discord id. Any other value fails the load, and
  the error names the forms.
- **A feature.** `heartbeat-chat`, on by default (ADR 0026). A build
  without it refuses a chat user at start.
- **The web chat keeps the news.** The answer stays in the transcript, so
  the web chat shows it, and the badge counts it as unread.
- **One picker.** `littleguy_core::tick_target::target` says who gets an
  answer: the user of the brief, the user of the heartbeat, or nobody. It
  reads the kind of the armed wake, which replaces the flag of the brief.
  `formal/verus/src/tick_target.rs` proves that each user gets exactly the
  ticks of its own kind, and that an answer to a person, a reflection and
  a booked wake reach nobody. A brief slot wins a tie on the one engine
  timer, so one tick never writes twice.
- **Once per report.** Each send keeps the report key in `memory.db`, as
  the brief does. The engine delivers at least once, so a retry finds the
  key. The store opens for this also with memory off. A retry of long news
  that failed in its middle sends only the rest (ADR
  `a-retry-sends-only-what-is-left`).
- **An early stop is no news.** When a bound or a failure ends a tick, the
  engine reports "The agent stopped early". The brief sends that text, at
  most once a day. A heartbeat does not: with the provider down, it would
  write to the owner at each tick. The tick log keeps it.
- **The kind survives a restart.** A wake that came due while the daemon
  was down fires in the first drive, before the new process arms one. No
  kind was set then, so the answer reached no chat. That lost the brief
  too, on each Sprite that slept past its slot. The daemon now reads the
  kind once at start from the setting that the engine timer holds, whose
  prompt starts with the mark of its kind.
- **The kind holds until the tick ends** (issue #584). A tick stays open
  while it waits to ask the model again. Nothing arms the next wake before
  that tick ends: no restart, no reload with a new plan, and no reflection
  after a memory pass. A new daemon and a new plan take over the due wake.
  The first arm of a plan also reads the tick count, so an earlier tick of
  the assistant never reads as the end of the open one.

## Consequences

- A tick gains no power. It stays read-only, no tool sends, and only the
  config names the user. The daemon sends the final answer, as it does for
  the brief.
- The text can hold what a tick read on the web. It goes to the owner
  alone, as the brief and each chat answer do.
- A change of `deliver` applies at a reload.
- A chat that is off gets a warning at start and at each reload. News for
  it stays in the web chat and does not go out later.
- When a send fails three times, the engine gives up. The web chat still
  holds the news.
- The kind is that of the armed wake, not of the report, because the
  engine report names no prompt. A tick that waits for more than an hour,
  for example on an approval, can outlive its arm. Its answer then follows
  the next arm, or stays in the web chat.

## Alternatives

- **A `to` key beside `deliver`**, as the issue also offers. Two keys can
  disagree, such as `deliver = "web"` with a `to`. One key cannot.
- **A second flag for the heartbeat.** Two flags can both be set. One kind
  cannot.
- **Reflections and booked wakes in the chat too.** The issue asks for the
  heartbeat. The picker has one place to add them.
