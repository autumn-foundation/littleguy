//! The SQL page of the owner (ADR sql-profiling).
//!
//! `/sql` shows the SQL profile of this `lg serve`: the wait and the hold
//! of each connection, the last slow statements and calls, the statements
//! that took the most time with their query plans, and the store calls by
//! file and line. It asks the daemon with an owner request, as each page
//! does. A reset clears the totals, so the owner can measure one action.

use std::time::Duration;

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Redirect, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_stores::sql_profile::pressure::Stall;
use littleguy_stores::sql_profile::{self, Plan, Slow, SlowKind, Snapshot, StatementStat, millis};

use super::{Answer, Request, ask, bar, note, page, signed, unread, when};

/// The most statements that the page lists.
const STATEMENTS: usize = 50;

/// The most call sites that the page lists.
const SITES: usize = 30;

/// The SQL profile of this daemon.
#[get("/sql")]
pub(super) async fn sql_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::SqlProfile).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/sql", count))
        @if let Answer::SqlProfile { profile } = &answer {
            (sql_body(profile, csrf.token()))
        } @else {
            main { (note(&answer)) }
        }
    };
    page(&unread::titled("SQL", count), Some(csrf.token()), &body).into_response()
}

/// Clears the totals of the profile. The profile is memory of this
/// process, not a store, so the page clears it with no request.
#[post("/sql/reset")]
pub(super) async fn reset(State(state): State<AppState>, session: Session) -> Response {
    if let Err(refused) = signed(&state, &session, false).await {
        return *refused;
    }
    sql_profile::global().reset();
    Redirect::to("/sql").into_response()
}

/// The body of the SQL page.
fn sql_body(snapshot: &Snapshot, csrf: &str) -> Markup {
    let flagged = snapshot
        .statements
        .iter()
        .filter(|stat| !stat.flags.is_clean())
        .count();
    html! {
        main #sql {
            div.page-head {
                div {
                    h1 { "SQL" }
                    p {
                        "The queries of the stores and the runtime database since "
                        (when(snapshot.since_ms)) ". A statement or a call of "
                        (millis(snapshot.slow)) " or more is slow. Set "
                        code { (sql_profile::SLOW_VAR) } " to change it."
                    }
                }
                form method="post" action="/sql/reset" {
                    input type="hidden" name="_csrf" value=(csrf);
                    button type="submit" { "Reset the totals" }
                }
            }
            @if flagged > 0 {
                p.error role="alert" {
                    (flagged) " statement(s) scan a growing table in full or build an automatic index. "
                    "Each one needs an index. They are marked below."
                }
            }
            (connections(snapshot))
            (slow_list(&snapshot.slow_list))
            (statements(&snapshot.statements))
            (sites(snapshot))
        }
    }
}

/// The wait and the hold of the connection of each database.
fn connections(snapshot: &Snapshot) -> Markup {
    html! {
        section #connections aria-labelledby="connections-head" {
            h2 #connections-head { "Connections" }
            p.muted {
                "Each database has one connection. A long wait means that another call held it."
            }
            @if snapshot.dbs.is_empty() {
                p.empty { "No store call yet." }
            } @else {
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "Database" } th { "Calls" } th { "Mean wait" } th { "Longest wait" }
                            th { "Mean hold" } th { "Longest hold" }
                        } }
                        tbody {
                            @for (db, stat) in &snapshot.dbs {
                                tr {
                                    td { (db) }
                                    td { (stat.calls) }
                                    td { (millis(stat.mean_wait())) }
                                    td { (millis(stat.max_wait)) }
                                    td { (millis(stat.mean_held())) }
                                    td { (millis(stat.max_held)) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// What the machine was short of during a slow entry, or `None` when it was
/// short of nothing that the page can show.
fn shortage(stall: Stall) -> Option<String> {
    let parts: Vec<String> = [
        ("the disk", stall.io),
        ("a core", stall.cpu),
        ("memory", stall.memory),
    ]
    .into_iter()
    .filter(|(_, took)| *took >= Duration::from_millis(1))
    .map(|(name, took)| format!("{name} for {}", millis(took)))
    .collect();
    (!parts.is_empty()).then(|| format!("the machine waited on {}", parts.join(", ")))
}

/// The last slow statements and calls.
fn slow_list(list: &[Slow]) -> Markup {
    html! {
        section #slow aria-labelledby="slow-head" {
            h2 #slow-head { "Slow" }
            @if list.is_empty() {
                p.empty { "Nothing was slow." }
            } @else {
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "When" } th { "Database" } th { "Took" } th { "What" } th { "Call site" }
                        } }
                        tbody {
                            @for slow in list {
                                tr {
                                    td { (when(slow.at_ms)) }
                                    td { (slow.db) }
                                    td { (millis(slow.took)) }
                                    td {
                                        @match &slow.kind {
                                            SlowKind::Statement(sql) => code { (sql) },
                                            SlowKind::Call => "a call held the connection",
                                            SlowKind::Wait => "a call waited for the connection",
                                            SlowKind::Busy => "the engine met a busy runtime file, so its drive ran again",
                                            SlowKind::Checkpoint => "a ship of the replicator checkpointed the WAL",
                                        }
                                        @if !slow.paused.is_zero() {
                                            " (the process paused for " (millis(slow.paused)) " of it)"
                                        }
                                        @if let Some(short) = shortage(slow.stall) {
                                            " (" (short) ")"
                                        }
                                    }
                                    td { code { (slow.site.as_deref().unwrap_or("-")) } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The statements that took the most time.
fn statements(list: &[StatementStat]) -> Markup {
    html! {
        section #statements aria-labelledby="statements-head" {
            h2 #statements-head { "Statements" }
            p.muted {
                "The most total time first. Full-scan steps and automatic index rows "
                "come from SQLite. Open a statement for its query plan."
            }
            @if list.is_empty() {
                p.empty { "No statement ran yet." }
            } @else {
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "Database" } th { "Statement" } th { "Runs" } th { "Total" }
                            th { "Mean" } th { "Longest" } th { "Full-scan steps" } th { "Sorts" }
                            th { "Auto index rows" }
                        } }
                        tbody {
                            @for stat in list.iter().take(STATEMENTS) { (statement_row(stat)) }
                        }
                    }
                }
            }
        }
    }
}

/// One statement, with its plan.
fn statement_row(stat: &StatementStat) -> Markup {
    let flag = if stat.flags.is_clean() {
        None
    } else {
        Some(if stat.flags.scans.is_empty() {
            String::from("builds an automatic index")
        } else {
            format!("scans {} in full", stat.flags.scans.join(", "))
        })
    };
    html! {
        tr.flagged[flag.is_some()] {
            td { (stat.db) }
            td {
                details {
                    summary {
                        code { (stat.sql) }
                        @if let Some(flag) = &flag { " " strong.error { (flag) } }
                    }
                    @match &stat.plan {
                        Some(Plan::Lines(lines)) => pre { @for line in lines { (line) "\n" } },
                        Some(Plan::Failed(why)) => p.muted { "No plan: " (why) },
                        None => p.muted { "No plan yet." },
                    }
                }
            }
            td { (stat.runs) }
            td { (millis(stat.total)) }
            td { (millis(stat.mean())) }
            td { (millis(stat.max)) }
            td { (stat.counters.fullscan_steps) }
            td { (stat.counters.sorts) }
            td { (stat.counters.autoindex_rows) }
        }
    }
}

/// The store calls that held their connection longest.
fn sites(snapshot: &Snapshot) -> Markup {
    html! {
        section #sites aria-labelledby="sites-head" {
            h2 #sites-head { "Store calls" }
            p.muted { "Each store call by the file and line of its caller, the most held time first." }
            @if snapshot.sites.is_empty() {
                p.empty { "No store call yet." }
            } @else {
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "Database" } th { "Call site" } th { "Calls" } th { "Held" }
                            th { "Mean hold" } th { "Longest hold" } th { "Longest wait" }
                        } }
                        tbody {
                            @for site in snapshot.sites.iter().take(SITES) {
                                tr {
                                    td { (site.db) }
                                    td { code { (site.site) } }
                                    td { (site.calls) }
                                    td { (millis(site.held)) }
                                    td { (millis(site.mean_held())) }
                                    td { (millis(site.max_held)) }
                                    td { (millis(site.max_wait)) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use littleguy_stores::sql_profile::{DbName, PlanFlags, Profiler};

    use super::*;

    #[test]
    fn a_statement_shows_its_plan_and_a_flagged_one_is_marked() {
        let profiler = Arc::new(Profiler::new(Duration::from_secs(60)));
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        profiler.attach(&mut conn, DbName::OAuth).unwrap();
        conn.execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);")
            .unwrap();
        profiler.run(
            DbName::OAuth,
            std::panic::Location::caller(),
            Duration::ZERO,
            &mut conn,
            |conn| {
                conn.query_row("SELECT count(*) FROM notes WHERE id = ?1", [1], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap();
            },
        );
        let mut snapshot = profiler.snapshot();
        let html = sql_body(&snapshot, "token").into_string();
        assert!(
            html.contains("SELECT count(*) FROM notes WHERE id = ?1"),
            "{html}"
        );
        assert!(
            html.contains("<pre>SEARCH notes USING INTEGER PRIMARY KEY (rowid=?)"),
            "{html}"
        );
        assert!(!html.contains("role=\"alert\""), "{html}");
        let mut flagged = snapshot.statements[0].clone();
        flagged.flags = PlanFlags {
            scans: vec![String::from("wakes")],
            ..PlanFlags::default()
        };
        snapshot.statements = vec![flagged];
        let html = sql_body(&snapshot, "token").into_string();
        assert!(html.contains("scans wakes in full"), "{html}");
        assert!(html.contains("class=\"flagged\""), "{html}");
        assert!(html.contains("role=\"alert\""), "{html}");
    }

    #[test]
    fn a_slow_entry_names_what_the_machine_was_short_of() {
        assert_eq!(shortage(Stall::default()), None);
        // A share under a millisecond would show as 0.
        let tiny = Stall {
            cpu: Duration::from_micros(400),
            ..Stall::default()
        };
        assert_eq!(shortage(tiny), None);
        let entry = Slow {
            at_ms: 0,
            db: DbName::Stores,
            kind: SlowKind::Call,
            took: Duration::from_secs(10),
            site: None,
            paused: Duration::ZERO,
            stall: Stall {
                io: Duration::from_millis(9_500),
                memory: Duration::from_millis(250),
                ..Stall::default()
            },
        };
        let page = slow_list(&[entry]).into_string();
        assert!(
            page.contains("(the machine waited on the disk for 9500.00 ms, memory for 250.00 ms)"),
            "{page}"
        );
    }
}
