# ADR 0015: Hooks that wake the host

## Status

Accepted, 2026-11-10. Amended 2026-12-01:
[ADR 0051](0051-littleguy-on-a-sprite.md) corrects the Sprite facts below. The
idle window is about 30 s today, a task can hold a Sprite running, and the
URL needs `--url-auth public`. Amended 2026-12-18: the health routes are
the bare probes only. A layer keeps the actuator of autumn-web off every
bind, and keeps a public bind to the hooks and the probes. Amended
2026-12-26: an unfinished request ends, and a hook checks its token before
it reads the body.

## Context

A Fly Sprite costs nothing while it sleeps. A spike on 2026-11-10 measured
what that means for `lg serve` on one Sprite:

- The Sprite paused about 60 s after the last inbound request.
- An outbound websocket did not keep it awake, with a ping every 41 s or
  every 5 s. So the Discord gateway and Slack Socket Mode cannot hold a
  sleeping host awake.
- A timer did not fire while the Sprite was paused. Every missed tick
  fired in one burst at the next wake.
- A wake through the API took 430 to 590 ms after a short idle, and 17.2 s
  once after 30 minutes.

So a sleeping littleguy needs something outside to wake it, and it must
stay awake until the work that the wake starts is done. Its heartbeats,
follow-ups and morning brief are timers inside the runtime.

## Decision

- **A `[hooks]` section turns the hooks on.** The app then serves on
  `hooks.bind`, which can be public. The default is `0.0.0.0:8080`, the
  port that a Sprite routes its URL to. There is still one HTTP server.
- **The pages serve only on a loopback address.** On a public bind the app
  serves the hooks and the health routes, not the pages, and the daemon
  makes no sign-in links, so `lg ui` refuses.
- **The health routes are the bare probes.** `/health`, `/live`, `/ready`
  and `/startup` answer `{"status":"ok"}` and nothing else. autumn-web
  also mounts its actuator on every app, and its metrics count each call
  of each route, so they show when the owner's channels, wakes and ticks
  arrive. The layer `web::edge` answers 404 for the actuator on every bind,
  and for every path but a hook or a probe on a public bind. Another user
  of the machine reaches a loopback bind too.
- **`POST /hooks/tick` runs one tick of the daemon** and answers once the
  runs block. The request stays open while a due timer runs the model, so
  the host does not pause in the middle of a run. A cron outside, or an
  always-on member of a fleet, calls it.
- **Each hook needs a bearer token.** It comes from the variable that
  `hooks.token_env` names, `LG_HOOK_TOKEN` by default, and has at least 32
  characters. A missing or short token stops `lg serve` before the
  database opens. The token is compared in constant time and never logged.
- **A stranger holds little, and not for long.** A caller with no token
  can still open a connection, so autumn-web gets limits: 10 s for the
  head of a request, 75 s for an idle connection, and 256 connections and
  requests at one time. Linux gives a process 1024 files by default, so
  the database, the owner socket and the model calls keep theirs. The
  whole body gets 30 s. A hook with a bearer token reads the body only
  after the token check. A Slack signature covers the body, so a Slack
  hook reads at most 1 MB first. A host with only hooks also turns off
  the form tokens of autumn-web, because their check reads the body of a
  form before the hook runs. No limit bounds the time of a hook that
  works. `lg-brain` takes the same connection limits. Strangers who keep
  all 256 connections busy still delay a hook. The daemon, its socket and
  its other channels keep working. Only a proxy in front can stop that.
- **The hooks are exempt from CSRF.** A machine calls them with the token,
  not a browser with a session.

```mermaid
sequenceDiagram
    participant Cron as cron or fleet
    participant Sprite as Sprite proxy
    participant App as lg serve (autumn-web)
    participant Loop as job loop
    Cron->>Sprite: POST /hooks/tick (Bearer token)
    Sprite->>App: wakes the Sprite, forwards
    App->>Loop: Job::Tick
    Loop->>Loop: poll due timers, drive the runs until they block
    Loop-->>App: ticked
    App-->>Cron: 200 ticked
    Note over Sprite: idle again, pauses about 60 s later
```

## Consequences

- A host that sleeps gets its timers through a tick. The tick decides how
  late a timer can be: a tick every 15 minutes makes a brief up to 15
  minutes late.
- Chat over the gateway or Socket Mode still needs a host that stays
  awake. The Slack Events API is a hook that the Slack signature guards
  ([ADR 0016](0016-slack-over-the-events-api.md)). Discord interactions cover slash commands only, so
  Discord direct messages keep the gateway.
- The pages and the hooks share one bind. To use the pages and the hooks
  on one machine, bind the hooks to a loopback address.
