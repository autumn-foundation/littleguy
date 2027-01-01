//! The tools that let the assistant debug its own runs.
//!
//! - `run_log`: one view of the log per call (ADR `one-tool-per-family`).
//!   `runs` lists the newest runs and how each one ended. `failures` lists
//!   the newest model or tool attempts that failed, and why. `wakes` lists
//!   the tick log: the heartbeats, briefs and booked wakes (ADR 0025).
//!   `fetches` counts the pages that `web_fetch` read in a window, and how
//!   many came back thin because a script builds them (ADR 0063), with
//!   the verdict of the Sources page.
//! - `model_usage`: the model calls of a window: tokens, cost and latency.
//!
//! Each view runs one fixed, read-only query. None of them reads a message.
//! An error text can quote what failed, for example a page that a fetch
//! read, and a tick answer can repeat what a page said. So `run_log`
//! carries the `untrusted_input` label, as the web tools do. `model_usage`
//! holds only numbers and names, so it stays apart and carries none: a
//! look at the cost does not taint a run. `[tools] runs` turns the tools
//! on or off.
//!
//! `runs` and `failures` read the runtime database through
//! [`littleguy_stores::RunLog`]. `wakes` and `fetches` read the memory
//! store. A thin page answers 200, so no failure shows it.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolEffect};
use jiff::Timestamp;
use littleguy_core::refusal::{as_refusal, refused};
use littleguy_core::sources;
use littleguy_stores::fetch_log::{Fetch, FetchStats};
use littleguy_stores::runlog::{Failure, Run, Usage};
use littleguy_stores::{RunLog, SqliteStores};
use littleguy_tools::FetchLog;
use serde_json::{Value, json};

/// The rows of a call that names no limit.
const DEFAULT_ROWS: u32 = 10;

/// The window of `model_usage` that names no hours: one day.
const DEFAULT_HOURS: u32 = 24;

/// The longest window of `model_usage`: 30 days.
const MAX_HOURS: u32 = 30 * 24;

/// The window of the `fetches` view that names no hours: the two weeks of
/// ADR 0063, as `lg sources` and the Sources page read, so all of them
/// give the owner one verdict (issue #550).
const FETCH_HOURS: u32 = sources::DEFAULT_DAYS * 24;

/// An epoch millisecond as RFC 3339, in UTC.
fn time(ms: Option<i64>) -> Value {
    ms.and_then(crate::stamp::from_millis)
        .map_or(Value::Null, |at| json!(crate::stamp::rfc3339(at)))
}

/// The whole number `name` of `input`, from 1 to `max`, or `default`.
fn bounded(input: &Value, name: &str, default: u32, max: u32) -> Result<u32, AgentError> {
    littleguy_core::tool_args::count(input, name, default, max).map_err(refused)
}

/// The start of the window of `hours` hours that `input` asks for, or of
/// `default` hours, in milliseconds.
fn since_of(input: &Value, default: u32) -> Result<i64, AgentError> {
    let hours = bounded(input, "hours", default, MAX_HOURS)?;
    let since = Timestamp::now() - jiff::SignedDuration::from_hours(i64::from(hours));
    Ok(since.as_millisecond())
}

fn run_json(run: &Run) -> Value {
    json!({
        "id": run.id,
        "workflow": run.workflow,
        "state": run.state,
        "started": time(run.started_ms),
        "closed": time(run.closed_ms),
        "attempt": run.attempt,
        "schedule": run.schedule,
        "error": run.error,
    })
}

fn failure_json(failure: &Failure) -> Value {
    json!({
        "run": failure.run,
        "workflow": failure.workflow,
        "activity": failure.activity,
        "attempt": failure.attempt,
        "error": failure.error,
    })
}

/// A cost in millionths of a dollar, as dollars.
#[expect(
    clippy::cast_precision_loss,
    reason = "a cost below 2^53 micro dollars is exact, and the ledger caps it far lower"
)]
fn dollars(micros: i64) -> f64 {
    micros as f64 / 1_000_000.0
}

fn usage_json(usage: &Usage) -> Value {
    json!({
        "model": usage.model,
        "calls": usage.calls,
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cost_usd": dollars(usage.cost_usd_micros),
        "unpriced_calls": usage.unpriced,
        "mean_latency_ms": usage.mean_latency_ms,
        "max_latency_ms": usage.max_latency_ms,
    })
}

/// Runs `read` on a thread that may block, because a query is blocking I/O.
async fn blocking<T: Send + 'static>(
    read: impl FnOnce() -> Result<T, AgentError> + Send + 'static,
) -> Result<T, AgentError> {
    tokio::task::spawn_blocking(read)
        .await
        .map_err(|error| refused(format!("the read stopped: {error}")))?
        .map_err(as_refusal)
}

/// The views of `run_log` that this daemon has: `runs` and `failures`
/// always, `wakes` with the memory store, `fetches` with the memory store
/// and `web_fetch`, and `verdicts` with the memory store and projects (ADR
/// `no-change-is-a-pass`).
fn views(memory: Option<&Arc<SqliteStores>>, fetches: bool, verdicts: bool) -> Vec<&'static str> {
    let mut views = vec!["runs", "failures"];
    if memory.is_some() {
        views.push("wakes");
        if fetches {
            views.push("fetches");
        }
        if cfg!(feature = "gate") {
            views.push("loads");
        }
        if verdicts && cfg!(feature = "projects") {
            views.push("verdicts");
        }
    }
    views
}

/// The description of `run_log` with `views`.
fn run_log_description(views: &[&str]) -> String {
    let mut text = String::from(
        "Read your own run log, to debug yourself. It shows no messages. One view per \
         call:\n\
         - runs (limit, failed_only): your newest runs, newest first: the workflow, how \
         each one ended (COMPLETED, FAILED, RUNNING and so on), when, and the error of a \
         failed run.\n\
         - failures (limit): your newest model calls and tool calls that failed, newest \
         first, with the error of each. A failed attempt can retry and then succeed. Use \
         it to find out why something went wrong.",
    );
    if views.contains(&"wakes") {
        text.push_str(
            "\n- wakes (limit): the newest times that you woke on your own, newest first: \
             heartbeats, briefs, reflections and the wakes you booked. Each says when it \
             was due, when it ended, and how it went: skipped by the precheck with no \
             model call, or the tools it called and the start of its answer. The runs view \
             cannot show these, because every op runs inside one long run.",
        );
    }
    if views.contains(&"fetches") {
        text.push_str("\n- fetches (hours): count the pages that web_fetch read in the last hours");
        // Writing to a `String` never fails.
        let _ = write!(
            text,
            " (default {FETCH_HOURS}, {} days), and how many came back thin: a script builds \
             the page in a browser, so the fetch got little text. It lists the reasons and the \
             hosts with the most thin pages. Use it when the owner asks whether you need a \
             browser: leave hours out, and answer with its verdict. A window of fewer than {} \
             pages is too few to judge.",
            sources::DEFAULT_DAYS,
            sources::MIN_PAGES,
        );
    }
    if views.contains(&"loads") {
        text.push_str(
            "\n- loads (hours, limit): for each skill and catalog tool, how often the context \
             gate named it at the head of a message or beside the work of a heartbeat, how often \
             you loaded it, and both, in the last hours (default 168). Rows are grouped by \
             routing fingerprint, newest first, and `tick/` starts the ones of heartbeats: \
             a new gate model, threshold or set of skills starts a new group. Use it when the \
             owner asks whether a skill gets used.",
        );
    }
    if views.contains(&"verdicts") {
        text.push_str(
            "\n- verdicts (limit): your newest no-change verdicts, newest first: the project, \
             the subject, the reason, each handle of evidence and whether git checked it, \
             and whether a later push of the same run took the verdict back (superseded).",
        );
    }
    text
}

/// The self-debug tools: `run_log` over the runtime database `db` and, when
/// set, the memory store `memory`, and `model_usage`. `fetches` adds the
/// view of the fetch log, and `verdicts` the view of the no-change
/// verdicts. Both need `memory`.
#[must_use]
pub fn tools(
    db: &Path,
    memory: Option<&Arc<SqliteStores>>,
    fetches: bool,
    verdicts: bool,
) -> Vec<Arc<dyn Tool>> {
    let log = RunLog::new(db);
    vec![
        run_log(
            log.clone(),
            memory.map(Arc::clone),
            views(memory, fetches, verdicts),
        ),
        model_usage(log),
    ]
}

/// `run_log` over `log` and `memory`, with `views`.
fn run_log(
    log: RunLog,
    memory: Option<Arc<SqliteStores>>,
    views: Vec<&'static str>,
) -> Arc<dyn Tool> {
    FnTool::new(
            "run_log",
            run_log_description(&views),
            json!({
                "type": "object",
                "properties": {
                    "view": {"type": "string", "enum": &views},
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": format!("runs, failures, wakes, loads, verdicts: the most rows. Default {DEFAULT_ROWS}."),
                    },
                    "failed_only": {
                        "type": "boolean",
                        "description": "runs: only the runs that failed, timed out, or were cancelled or terminated.",
                    },
                    "hours": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_HOURS,
                        "description": "fetches, loads: the window, in hours.",
                    },
                },
                "required": ["view"],
            }),
            move |input| {
                let log = log.clone();
                let memory = memory.clone();
                let known = views.clone();
                async move {
                    let refuse = |reason: String| {
                        refused(format!("{reason}. Use one of: {}", known.join(", ")))
                    };
                    let view =
                        littleguy_core::tool_args::text(&input, "view").map_err(refuse)?;
                    let no_view = || refuse(format!("there is no view `{view}`"));
                    if !known.contains(&view) {
                        return Err(no_view());
                    }
                    let limit = bounded(&input, "limit", DEFAULT_ROWS, u32::MAX)?;
                    match (view, memory) {
                        ("runs", _) => {
                            let failed_only = input["failed_only"].as_bool().unwrap_or(false);
                            let rows = blocking(move || log.runs(limit, failed_only)).await?;
                            Ok(json!({"runs": rows.iter().map(run_json).collect::<Vec<_>>()}))
                        }
                        ("failures", _) => {
                            let rows = blocking(move || log.failures(limit)).await?;
                            Ok(json!({"failures": rows.iter().map(failure_json).collect::<Vec<_>>()}))
                        }
                        ("wakes", Some(stores)) => {
                            let rows = blocking(move || stores.recent_ticks(limit)).await?;
                            Ok(json!({"ticks": rows.iter().map(|tick| json!({
                                "kind": tick.kind,
                                "due": time(Some(tick.due_ms)),
                                "ended": time(Some(tick.seen_ms)),
                                "outcome": tick.outcome,
                            })).collect::<Vec<_>>()}))
                        }
                        ("fetches", Some(stores)) => {
                            let since_ms = since_of(&input, FETCH_HOURS)?;
                            let stats =
                                blocking(move || stores.fetch_stats(since_ms, TOP_HOSTS)).await?;
                            Ok(stats_json(since_ms, &stats))
                        }
                        ("loads", Some(stores)) => {
                            let since_ms = since_of(&input, 7 * 24)?;
                            let rows =
                                blocking(move || stores.load_stats(since_ms, limit)).await?;
                            Ok(json!({
                                "since": time(Some(since_ms)),
                                "loads": rows.iter().map(|row| json!({
                                    "fingerprint": row.fingerprint,
                                    "kind": row.kind,
                                    "name": row.name,
                                    "named": row.routed,
                                    "loaded": row.loaded,
                                    "named_and_loaded": row.routed_and_loaded,
                                })).collect::<Vec<_>>(),
                            }))
                        }
                        #[cfg(feature = "projects")]
                        ("verdicts", Some(stores)) => verdicts_view(stores, limit).await,
                        _ => Err(no_view()),
                    }
                }
            },
        )
        .effect(ToolEffect::ReadOnly)
        .idempotent()
        .label(labels::UNTRUSTED_INPUT)
        .shared()
}

/// The `verdicts` view: the newest no-change verdicts, newest first.
#[cfg(feature = "projects")]
async fn verdicts_view(stores: Arc<SqliteStores>, limit: u32) -> Result<Value, AgentError> {
    let rows = blocking(move || stores.verdicts(None, limit)).await?;
    Ok(json!({"verdicts": rows
        .iter()
        .map(crate::projects::no_change::shown)
        .collect::<Vec<_>>()}))
}

/// `model_usage` over `log`. It holds only numbers and names, so it carries
/// no label.
fn model_usage(log: RunLog) -> Arc<dyn Tool> {
    FnTool::new(
        "model_usage",
        "Sum your own model calls of the last hours, per model: calls, tokens, cost in \
             US dollars and latency. A call with no price counts as unpriced.",
        json!({
            "type": "object",
            "properties": {
                "hours": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_HOURS,
                    "description": format!("The window, in hours. Default {DEFAULT_HOURS}."),
                },
            },
        }),
        move |input| {
            let log = log.clone();
            async move {
                let since_ms = since_of(&input, DEFAULT_HOURS)?;
                let rows = blocking(move || log.usage(since_ms)).await?;
                Ok(json!({
                    "since": time(Some(since_ms)),
                    "models": rows.iter().map(usage_json).collect::<Vec<_>>(),
                }))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .shared()
}

/// The thin hosts that the `fetches` view lists.
const TOP_HOSTS: u32 = 10;

/// The fetch log in the memory store, which `web_fetch` reports to.
#[derive(Debug)]
pub struct StoredFetches {
    stores: Arc<SqliteStores>,
}

impl StoredFetches {
    /// A log that writes to `stores`.
    #[must_use]
    pub fn new(stores: &Arc<SqliteStores>) -> Self {
        Self {
            stores: Arc::clone(stores),
        }
    }
}

impl FetchLog for StoredFetches {
    fn fetched(&self, host: &str, thin: Option<&'static str>) {
        let stores = Arc::clone(&self.stores);
        let fetch = Fetch {
            at_ms: Timestamp::now().as_millisecond(),
            host: host.to_owned(),
            thin: thin.map(str::to_owned),
        };
        let write = move || {
            let _busy = littleguy_core::sprite_hold::busy_soon();
            if let Err(error) = stores.record_fetch(&fetch) {
                tracing::warn!(%error, "the fetch log did not write");
            }
        };
        // A write waits on the store lock, so it runs off the async thread.
        // The count is a hint, and a lost row costs nothing.
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(write)),
            Err(_) => write(),
        }
    }
}

/// The share of thin pages, in percent with one decimal.
#[expect(
    clippy::cast_precision_loss,
    reason = "the log keeps 5000 rows at most, far below 2^53"
)]
fn percent(stats: &FetchStats) -> f64 {
    if stats.total == 0 {
        return 0.0;
    }
    (stats.thin as f64 * 1000.0 / stats.total as f64).round() / 10.0
}

fn stats_json(since_ms: i64, stats: &FetchStats) -> Value {
    let counts = |rows: &[(String, u64)], key: &str| {
        rows.iter()
            .map(|(name, n)| json!({key: name, "thin": n}))
            .collect::<Vec<_>>()
    };
    json!({
        "since": time(Some(since_ms)),
        "pages": stats.total,
        "thin": stats.thin,
        "thin_percent": percent(stats),
        "verdict": sources::verdict(stats.total, stats.thin).word(),
        "reasons": counts(&stats.reasons, "reason"),
        "hosts": counts(&stats.hosts, "host"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_outside_its_schema_is_refused() {
        assert_eq!(bounded(&json!({}), "limit", 10, 50).unwrap(), 10);
        assert_eq!(bounded(&json!({"limit": 50}), "limit", 10, 50).unwrap(), 50);
        for limit in [json!(0), json!(51), json!(-3), json!("7")] {
            let error = bounded(&json!({"limit": limit}), "limit", 10, 50).unwrap_err();
            assert!(error.message().contains("from 1 to 50"), "{error}");
        }
    }

    #[tokio::test]
    async fn fetch_stats_count_what_the_log_recorded() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let log = StoredFetches::new(&stores);
        // Outside a runtime the write runs at once.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                log.fetched("notion.site", Some("empty_root"));
                log.fetched("arxiv.org", None);
                log.fetched("arxiv.org", None);
                log.fetched("arxiv.org", None);
            });
        });
        let tool = tools(Path::new("lg.db"), Some(&stores), true, false).remove(0);
        assert_eq!(tool.effect(), ToolEffect::ReadOnly);
        let out = tool
            .execute(
                json!({"view": "fetches", "hours": 1}),
                &autumn_harvest_agent::ToolContext::new(
                    autumn_harvest_agent::RunId::new("run-1"),
                    String::from("call-1"),
                ),
            )
            .await
            .unwrap();
        assert_eq!(out["pages"], 4);
        assert_eq!(out["thin"], 1);
        assert_eq!(out["thin_percent"], 25.0);
        assert_eq!(out["reasons"], json!([{"reason": "empty_root", "thin": 1}]));
        assert_eq!(out["hosts"], json!([{"host": "notion.site", "thin": 1}]));
    }

    /// Issue #550: the view and the Sources page answer "do you need a
    /// browser?" alike. Both read two weeks, and both want 20 pages.
    #[tokio::test]
    async fn the_fetches_view_gives_the_verdict_of_the_sources_page() {
        use littleguy_core::sources::DAY_MS;

        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let now = Timestamp::now().as_millisecond();
        let read = |days_ago: i64, pages: usize, thin: Option<&str>| {
            for _ in 0..pages {
                stores
                    .record_fetch(&Fetch {
                        at_ms: now - days_ago * DAY_MS,
                        host: String::from("a.example"),
                        thin: thin.map(str::to_owned),
                    })
                    .unwrap();
            }
        };
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("run-1"),
            String::from("call-1"),
        );
        let tool = tools(Path::new("lg.db"), Some(&stores), true, false).remove(0);
        // 10 pages this week with 2 thin, and 30 full pages the week before.
        read(20, 5, Some("empty_root"));
        read(10, 30, None);
        read(1, 8, None);
        read(1, 2, Some("empty_root"));
        let view = json!({"view": "fetches"});
        let out = tool.execute(view.clone(), &ctx).await.unwrap();
        assert_eq!((&out["pages"], &out["thin"]), (&json!(40), &json!(2)));
        assert_eq!(out["verdict"], "web_fetch is enough");
        // One week alone holds too few pages for a verdict.
        let week = json!({"view": "fetches", "hours": 168});
        let out = tool.execute(week, &ctx).await.unwrap();
        assert_eq!((&out["pages"], &out["thin"]), (&json!(10), &json!(2)));
        assert_eq!(out["verdict"], "too few pages");
        read(1, 1, Some("empty_root"));
        let out = tool.execute(view, &ctx).await.unwrap();
        assert_eq!(out["verdict"], "a browser would help");
        let text = tool.description();
        assert!(text.contains("default 336, 14 days"), "{text}");
        assert!(text.contains("fewer than 20 pages"), "{text}");
    }

    /// The verdicts view lists the no-change verdicts with their evidence,
    /// only when the daemon has projects (ADR `no-change-is-a-pass`).
    #[cfg(feature = "projects")]
    #[tokio::test]
    async fn the_verdicts_view_lists_the_verdicts() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        stores
            .add_verdict(&littleguy_stores::verdicts::NewVerdict {
                project: "app",
                subject_kind: "issue",
                subject_id: "12",
                reason: "already_fixed",
                evidence: r#"[{"commit":"abc1234","checked":true}]"#,
                head: "abc1234",
                summary: "fixed\u{0}before",
                run_id: "r:s1",
                at_ms: 1_000,
            })
            .unwrap();
        assert!(!views(Some(&stores), false, false).contains(&"verdicts"));
        let tool = tools(Path::new("lg.db"), Some(&stores), false, true).remove(0);
        assert!(tool.description().contains("- verdicts"));
        let out = tool
            .execute(
                json!({"view": "verdicts"}),
                &autumn_harvest_agent::ToolContext::new(
                    autumn_harvest_agent::RunId::new("run-1"),
                    String::from("call-1"),
                ),
            )
            .await
            .unwrap();
        let rows = out["verdicts"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["subject"], "issue 12");
        assert_eq!(rows[0]["evidence"][0]["checked"], true);
        assert_eq!(
            rows[0]["summary"], "fixed before",
            "control text is taken out"
        );
        assert_eq!(rows[0]["superseded"], false);
    }

    #[test]
    fn no_pages_is_no_percent() {
        assert!(percent(&FetchStats::default()).abs() < f64::EPSILON);
        let stats = FetchStats {
            total: 3,
            thin: 1,
            ..FetchStats::default()
        };
        assert!((percent(&stats) - 33.3).abs() < f64::EPSILON);
    }

    #[test]
    fn times_and_costs_read_well() {
        assert_eq!(time(Some(0)), json!("1970-01-01T00:00:00+00:00"));
        assert_eq!(time(None), Value::Null);
        assert!((dollars(1_500_000) - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn the_tools_read_only_and_label_their_error_text() {
        let tools = tools(Path::new("lg.db"), None, true, false);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
        assert_eq!(names, ["run_log", "model_usage"]);
        for tool in &tools {
            assert_eq!(tool.effect(), ToolEffect::ReadOnly, "{}", tool.name());
        }
        let untrusted = |tool: &Arc<dyn Tool>| {
            tool.labels()
                .iter()
                .any(|label| label == labels::UNTRUSTED_INPUT)
        };
        assert!(untrusted(&tools[0]));
        assert!(!untrusted(&tools[1]), "usage holds no text");
    }

    #[test]
    fn the_views_follow_the_stores_that_the_daemon_has() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        // The load log of the context gate comes with the `gate` feature.
        let loads: &[&str] = if cfg!(feature = "gate") {
            &["loads"]
        } else {
            &[]
        };
        let with = |base: &[&'static str]| -> Vec<&'static str> {
            base.iter().copied().chain(loads.iter().copied()).collect()
        };
        assert_eq!(views(None, true, false), ["runs", "failures"]);
        assert_eq!(
            views(Some(&stores), false, false),
            with(&["runs", "failures", "wakes"])
        );
        assert_eq!(
            views(Some(&stores), true, false),
            with(&["runs", "failures", "wakes", "fetches"])
        );
        let bare = tools(Path::new("lg.db"), None, true, false).remove(0);
        assert_eq!(
            bare.input_schema()["properties"]["view"]["enum"],
            json!(["runs", "failures"])
        );
        assert!(!bare.description().contains("fetches ("));
        let full = tools(Path::new("lg.db"), Some(&stores), true, false).remove(0);
        assert!(full.description().contains("- wakes (limit)"));
        assert!(full.description().contains("- fetches (hours)"));
        assert_eq!(
            full.description().contains("- loads (hours, limit)"),
            cfg!(feature = "gate")
        );
    }

    #[cfg(feature = "gate")]
    #[tokio::test]
    async fn the_loads_view_counts_each_piece_of_the_gate_log() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let now = Timestamp::now().as_millisecond();
        stores
            .record_loads(&[littleguy_stores::gate_log::Load {
                at_ms: now,
                fingerprint: String::from("jev/jev-1/t500/m4/a0/00"),
                kind: String::from("skill"),
                name: String::from("triage-inbox"),
                p: Some(900),
                routed: true,
                loaded: true,
                message: None,
            }])
            .unwrap();
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("run-1"),
            String::from("call-1"),
        );
        let tool = tools(Path::new("lg.db"), Some(&stores), false, false).remove(0);
        let out = tool.execute(json!({"view": "loads"}), &ctx).await.unwrap();
        assert_eq!(out["loads"][0]["name"], "triage-inbox");
        assert_eq!(out["loads"][0]["named_and_loaded"], 1);
    }

    #[tokio::test]
    async fn run_log_reads_the_tick_log_and_refuses_a_view_it_lacks() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("run-1"),
            String::from("call-1"),
        );
        let full = tools(Path::new("lg.db"), Some(&stores), false, false).remove(0);
        let wakes = full.execute(json!({"view": "wakes"}), &ctx).await.unwrap();
        assert_eq!(wakes["ticks"], json!([]));
        let error = full
            .execute(json!({"view": "fetches"}), &ctx)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
        assert!(error.message().contains("runs, failures, wakes"), "{error}");
        let bare = tools(Path::new("lg.db"), None, false, false).remove(0);
        assert!(bare.execute(json!({"view": "wakes"}), &ctx).await.is_err());
        // Issue #261: no view is not a view with an empty name.
        let error = bare.execute(json!({}), &ctx).await.unwrap_err();
        assert!(error.message().contains("`view` is missing"), "{error}");
        assert!(
            error.message().contains("Use one of: runs, failures"),
            "{error}"
        );
    }

    /// Issue #261: the schema says that the least is 1.
    #[tokio::test]
    async fn the_run_log_tools_refuse_a_zero() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("run-1"),
            String::from("call-1"),
        );
        let both = tools(Path::new("lg.db"), Some(&stores), true, false);
        for (tool, input, says) in [
            (
                &both[0],
                json!({"view": "runs", "limit": 0}),
                "`limit` is 0",
            ),
            (
                &both[0],
                json!({"view": "fetches", "hours": 0}),
                "`hours` is 0",
            ),
            (&both[1], json!({"hours": 0}), "`hours` is 0"),
        ] {
            let error = tool.execute(input, &ctx).await.unwrap_err();
            assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
            assert!(error.message().contains(says), "{error}");
        }
    }
}
