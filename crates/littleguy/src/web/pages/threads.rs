//! The side threads beside the chat (ADR `a-littleguy-has-side-threads`).
//!
//! The list shows the main chat first, then each thread with its state. A
//! thread opens in the chat view of the main chat, on its own turns and its
//! own approvals. The list asks again on its own, so a thread that finishes
//! or waits shows it on each open chat.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::http::StatusCode;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::SubthreadId;
use serde::Deserialize;

use super::{
    Answer, Message, Owner, Request, Room, ThreadQuery, Turn, answer_stream, ask, bar,
    conversation, cursor_end, memory_alert, note, page, pending, signed, thread_turns, turn,
    turn_key, unread,
};
use crate::protocol::{SubthreadEntry, SubthreadPhase, SubthreadStep};

#[cfg(feature = "thread-picker")]
mod picker;
/// A build without `thread-picker` offers no model, and reads none.
#[cfg(not(feature = "thread-picker"))]
mod picker {
    use littleguy_core::thread_model::ThreadModel;

    use super::{Markup, SubthreadEntry, html};

    /// The fields of a form that names no model.
    #[derive(Debug, Default, serde::Deserialize)]
    pub struct Pick {}

    impl Pick {
        #[expect(clippy::unused_self, reason = "the other build reads its fields")]
        pub const fn choice(&self) -> Option<ThreadModel> {
            None
        }

        #[expect(clippy::unused_self, reason = "the other build reads its fields")]
        pub fn fields(&self, _: &[SubthreadEntry]) -> Markup {
            html! {}
        }
    }
}
use picker::Pick;

#[cfg(feature = "thread-go-on")]
pub(super) mod early;
/// A build without `thread-go-on` says only that a thread is idle.
#[cfg(not(feature = "thread-go-on"))]
mod early {
    use super::{Markup, SubthreadEntry, html};

    pub fn block(_: &SubthreadEntry, _: bool) -> Markup {
        html! {}
    }
}

#[cfg(feature = "thread-resend")]
pub(super) mod unanswered;
/// A build without `thread-resend` keeps no message for the owner.
#[cfg(not(feature = "thread-resend"))]
mod unanswered {
    use super::{Markup, Owner, SubthreadEntry, html};

    pub fn block(_: &Owner, _: &SubthreadEntry, _: bool) -> std::future::Ready<Markup> {
        std::future::ready(html! {})
    }
}

/// The time between two reads of the list.
const LIST_EVERY: &str = "every 10s, lg-threads";

/// The time between two looks at a turn that ran when the page opened.
const TURN_EVERY: &str = "every 2s";

/// `request` for the thread `id`.
fn within(thread: SubthreadId, request: Request) -> Request {
    Request::InSubthread {
        thread,
        request: Box::new(request),
    }
}

/// The threads, or `None` in a daemon that has none to give.
async fn listed(web: &Owner) -> Option<Vec<SubthreadEntry>> {
    match ask(web, Request::Subthreads).await {
        Answer::Subthreads { entries } => Some(entries),
        _ => None,
    }
}

/// The thread `id`, or `None` when there is no such thread. The daemon
/// reads one row for it and not the list, which grows for as long as the
/// owner has threads (ADR `sql-profiling`).
async fn one(web: &Owner, id: SubthreadId) -> Option<SubthreadEntry> {
    match ask(web, Request::SubthreadShow { thread: id }).await {
        Answer::Subthread { entry } => Some(entry),
        _ => None,
    }
}

/// The list beside the chat, with the thread `open` marked. `None` marks
/// the main chat.
pub(super) async fn beside(web: &Owner, csrf: &str, open: Option<SubthreadId>) -> Markup {
    let Some(entries) = listed(web).await else {
        return html! {};
    };
    let src = open.map_or_else(
        || String::from("/threads"),
        |open| format!("/threads?open={}", open.get()),
    );
    html! {
        aside.threads {
            nav #threads aria-label="Threads" hx-get=(src) hx-trigger=(LIST_EVERY)
                hx-swap="innerHTML" {
                (links(&entries, open))
            }
            (new_thread(csrf, &Pick::default(), &entries))
        }
    }
}

/// The form that opens a thread, with the model `pick` in its fields.
/// `entries` are the threads of now.
fn new_thread(csrf: &str, pick: &Pick, entries: &[SubthreadEntry]) -> Markup {
    html! {
        form.new-thread method="post" action="/threads" {
            input type="hidden" name="_csrf" value=(csrf);
            button type="submit" { "New thread" }
            (pick.fields(entries))
        }
    }
}

/// The links of the list: the main chat, the open threads, and the archived
/// ones behind a fold.
fn links(entries: &[SubthreadEntry], open: Option<SubthreadId>) -> Markup {
    let (away, here): (Vec<_>, Vec<_>) = entries
        .iter()
        .partition(|entry| entry.phase == SubthreadPhase::Archived);
    html! {
        a #thread-main href="/" aria-current=[open.is_none().then_some("page")] { "Main chat" }
        @for entry in here { (link(entry, open)) }
        @if !away.is_empty() {
            details open[away.iter().any(|entry| Some(entry.id) == open)] {
                summary { "Archived" }
                @for entry in away { (link(entry, open)) }
            }
        }
    }
}

/// The time now, in epoch milliseconds.
fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// One thread of the list. An idle thread says nothing after its name, unless
/// a message got no answer there or its last turn stopped early. A thread that runs a tool call says what the call does (ADR
/// `a-side-thread-says-what-it-does-now`).
fn link(entry: &SubthreadEntry, open: Option<SubthreadId>) -> Markup {
    let state = match entry.phase {
        SubthreadPhase::Working => Some("working"),
        SubthreadPhase::Waiting => Some("waiting"),
        SubthreadPhase::Idle | SubthreadPhase::Archived => None,
    };
    html! {
        a id=(format!("thread-{}", entry.id.get())) href=(path(entry.id))
            aria-current=[(open == Some(entry.id)).then_some("page")] {
            span.name { (entry.name()) }
            @if let Some(state) = state {
                " " span.state.(state) { (entry.phase.label()) }
            } @else if entry.unanswered > 0 {
                " " span.state { "no answer" }
            } @else if entry.early_stop.is_some() && entry.phase == SubthreadPhase::Idle {
                " " span.state { "stopped early" }
            }
            @if let Some(step) = &entry.step {
                @let now = now_ms();
                // A narrow list cuts the call, and never the time.
                " " span.step title=(step.line(now)) {
                    span.about { (step.about) }
                    @if let Some(time) = littleguy_core::steps::time(step.since_ms, now) {
                        " " span { "(" (time) ")" }
                    }
                }
            }
        }
    }
}

/// The page of the thread `id`.
fn path(id: SubthreadId) -> String {
    format!("/threads/{}", id.get())
}

/// Which thread a page shows, for its list.
#[derive(Debug, Deserialize)]
pub(super) struct Open {
    open: Option<SubthreadId>,
}

/// The name of a thread, on its page. With `oob`, it replaces the one of the
/// page from an htmx answer: the first message names a thread.
fn heading(entry: &SubthreadEntry, oob: bool) -> Markup {
    html! {
        h2 #thread-name hx-swap-oob=[oob.then_some("true")] { (entry.name()) }
    }
}

/// What the thread of `entry` spent since it opened. `None` before its
/// first model call, and in a build without `thread-spend`.
async fn cost_of(web: &Owner, entry: &SubthreadEntry) -> Option<String> {
    let since_ms = entry.created_ms;
    cost_in(&ask(web, within(entry.id, Request::Spend { since_ms })).await)
}

/// The cost in the answer to a `spend` request. A purge can take each call
/// of an old thread, so a partial answer with no row is still a floor.
fn cost_in(answer: &Answer) -> Option<String> {
    let Answer::Spend {
        models, partial, ..
    } = answer
    else {
        return None;
    };
    if models.is_empty() && !partial {
        return None;
    }
    let micros = models.iter().map(|row| row.cost_usd_micros).sum();
    let floor = *partial || models.iter().any(|row| row.unpriced_calls > 0);
    Some(littleguy_core::diary::dollars(micros, floor))
}

/// The cost so far of a thread, on its page (ADR
/// `a-side-thread-shows-its-cost`). With `oob`, it replaces the one of the
/// page from an htmx answer. The element is there with no cost too, so the
/// first cost has a place.
fn cost(cost: Option<&str>, oob: bool) -> Markup {
    html! {
        span #thread-cost.state hidden[cost.is_none()] hx-swap-oob=[oob.then_some("true")]
            title="What this thread spent on model calls. A + means that some calls have no price or are gone" {
            @if let Some(cost) = cost { (cost) " so far" }
        }
    }
}

/// The links of the list, for a page that asks again.
#[get("/threads")]
pub(super) async fn list(
    State(state): State<AppState>,
    session: Session,
    Query(open): Query<Open>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    // The old list stays when the daemon gives none.
    let Some(entries) = listed(&web).await else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let shown = entries.iter().find(|entry| Some(entry.id) == open.open);
    html! {
        (links(&entries, open.open))
        @if let Some(entry) = shown {
            (heading(entry, true))
            (cost(cost_of(&web, entry).await.as_deref(), true))
            (early::block(entry, true))
            (unanswered::block(&web, entry, true).await)
        }
    }
    .into_response()
}

/// Opens a new thread, and goes to it. Its first message names it. A model
/// that cannot run shows why, with the form as the owner filled it.
#[post("/threads")]
pub(super) async fn open(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Form(pick): Form<Pick>,
) -> Response {
    let model = pick.choice();
    let again = model.as_ref().map(|_| new_thread(csrf.token(), &pick, &[]));
    let request = Request::SubthreadOpen {
        key: crate::client::fresh_message_id(),
        title: None,
        project: None,
        model,
    };
    change(&state, &session, &csrf, (None, again), request).await
}

/// The new name of a thread.
#[derive(Debug, Deserialize)]
pub(super) struct Name {
    title: String,
}

/// Gives the thread `id` another name.
#[post("/threads/{id}/name")]
pub(super) async fn rename(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Path(id): Path<SubthreadId>,
    Form(name): Form<Name>,
) -> Response {
    let request = Request::SubthreadRename {
        thread: id,
        title: name.title,
    };
    change(&state, &session, &csrf, (Some(id), None), request).await
}

/// Archives the thread `id`. Its page stays readable.
#[post("/threads/{id}/archive")]
pub(super) async fn archive(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Path(id): Path<SubthreadId>,
) -> Response {
    let request = Request::SubthreadArchive { thread: id };
    change(&state, &session, &csrf, (Some(id), None), request).await
}

/// Takes the thread `id` back from the archive.
#[post("/threads/{id}/restore")]
pub(super) async fn restore(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Path(id): Path<SubthreadId>,
) -> Response {
    let request = Request::SubthreadRestore { thread: id };
    change(&state, &session, &csrf, (Some(id), None), request).await
}

/// Sends `request`, and goes to the thread that it answers. A refusal shows
/// with the form `again`, and a way back to the thread `from` or to the main
/// chat.
async fn change(
    state: &AppState,
    session: &Session,
    csrf: &CsrfToken,
    (from, again): (Option<SubthreadId>, Option<Markup>),
    request: Request,
) -> Response {
    let web = match signed(state, session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match ask(&web, request).await {
        Answer::Subthread { entry } => Redirect::to(&path(entry.id)).into_response(),
        refused => {
            let back = from.map_or_else(|| String::from("/"), path);
            let body = html! {
                (note(&refused))
                @if let Some(form) = again { (form) }
                p { a href=(back) { "Go back" } }
            };
            alone(&web, csrf, StatusCode::CONFLICT, &body).await
        }
    }
}

/// A page with only `body` under the bar.
async fn alone(web: &Owner, csrf: &CsrfToken, status: StatusCode, body: &Markup) -> Response {
    let count = unread::count(web).await;
    let body = html! {
        (bar(csrf.token(), "/threads", count))
        main.alone { (body) }
    };
    let title = unread::titled("Thread", count);
    (status, page(&title, Some(csrf.token()), &body)).into_response()
}

/// The chat of the thread `id`.
#[get("/threads/{id}")]
pub(super) async fn show(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Path(id): Path<SubthreadId>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let Some(entry) = one(&web, id).await else {
        let body =
            html! { p.error { "There is no thread " (id) "." } p { a href="/" { "Main chat" } } };
        return alone(&web, &csrf, StatusCode::NOT_FOUND, &body).await;
    };
    let answer = ask(&web, within(id, Request::Thread)).await;
    let turns: &[Turn] = match &answer {
        Answer::Thread { turns, .. } => turns,
        _ => &[],
    };
    // A turn that runs, or a message with no answer, is more than a new thread.
    let new = turns.is_empty() && entry.unanswered == 0 && entry.phase != SubthreadPhase::Working;
    let count = unread::count(&web).await;
    let cards = pending(&web, Some(id)).await;
    let spent = cost_of(&web, &entry).await;
    let lost = unanswered::block(&web, &entry, false).await;
    let base = path(id);
    let body = html! {
        (bar(csrf.token(), "/threads", count))
        (memory_alert(&web))
        div.room {
            (beside(&web, csrf.token(), Some(id)).await)
            (conversation(&Room {
                head: Some(&head(&entry, spent.as_deref(), csrf.token())),
                turns: &html! {
                    @match &answer {
                        Answer::Thread { .. } if new => p.empty {
                            "A new thread. It knows what littleguy remembers, and starts with a \
                             copy of its files. The main chat goes on beside it."
                        },
                        Answer::Thread { .. } => (thread_turns(turns, None, &format!("{base}/earlier"))),
                        other => (note(other)),
                    }
                },
                pending: &html! { (early::block(&entry, false)) (lost) (cards) },
                polls: &html! {
                    @if entry.phase == SubthreadPhase::Working { (joined(&entry, turns)) }
                },
                send: (entry.phase != SubthreadPhase::Archived).then(|| format!("{base}/chat")).as_deref(),
                draft: "",
                hints: &html! {
                    " · "
                    a #to-main href=(format!("/?from={}", id.get())) { "Send to main chat" }
                },
            }))
        }
    };
    let title = unread::titled(&entry.name(), count);
    page(&title, Some(csrf.token()), &body).into_response()
}

/// The name of a thread, what it `spent`, and what the owner can do with it.
fn head(entry: &SubthreadEntry, spent: Option<&str>, csrf: &str) -> Markup {
    let base = path(entry.id);
    let archived = entry.phase == SubthreadPhase::Archived;
    let (action, label) = if archived {
        ("restore", "Restore")
    } else {
        ("archive", "Archive")
    };
    html! {
        header.thread-head {
            (heading(entry, false))
            @if archived { span.state { "archived" } }
            @if let Some(model) = &entry.model {
                span.state.model title="The model of this thread" { (model.line()) }
            }
            (cost(spent, false))
            details {
                summary { "Rename" }
                form method="post" action={ (base) "/name" } {
                    input type="hidden" name="_csrf" value=(csrf);
                    input name="title" value=(entry.name()) required aria-label="Name of the thread";
                    button type="submit" { "Save" }
                }
            }
            form method="post" action={ (base) "/" (action) } {
                input type="hidden" name="_csrf" value=(csrf);
                button type="submit" { (label) }
            }
        }
    }
}

/// The element that waits for the turn of `entry`, which ran when the page
/// opened. The page shows `turns`.
fn joined(entry: &SubthreadEntry, turns: &[Turn]) -> Markup {
    let last = turns.last().map(turn_key).unwrap_or_default();
    let at = turns.len().saturating_sub(1);
    running(entry.id, at, &last, entry.step.as_ref())
}

/// The element that waits for a turn of the thread `id`. The page shows the
/// turns up to the one at `at` with the key `last`, and the tool call
/// `step`. The chat script shows the step, and keeps the box locked while
/// the element is there.
fn running(id: SubthreadId, at: usize, last: &str, step: Option<&SubthreadStep>) -> Markup {
    let key = step.map(SubthreadStep::key);
    let mut src = format!("{}/ended?before={at}&key={last}", path(id));
    if let Some(key) = &key {
        src = format!("{src}&step={key}");
    }
    html! {
        div #working hidden hx-get=(src) hx-trigger=(TURN_EVERY) hx-swap="outerHTML"
            data-step=[step.map(|step| &step.about)] data-call=[key] {}
    }
}

/// What a page with a running turn shows already.
#[derive(Debug, Deserialize)]
pub(super) struct Joined {
    before: usize,
    key: String,
    /// The key of the tool call that the page shows.
    step: Option<String>,
}

/// The turns after the turn `index` with the key `key`. A page that showed
/// no turn has no key, and gets each one. So does a page whose last turn
/// left the window.
fn after<'a>(turns: &'a [Turn], index: usize, key: &str) -> &'a [Turn] {
    let known = turns.iter().any(|turn| turn_key(turn) == key);
    if known {
        &turns[cursor_end(turns, index, key) + 1..]
    } else {
        turns
    }
}

/// The turns that came since the page opened, once the turn ended. Until
/// then the page asks again. It gets the tool call that runs now when that
/// is not the one that it shows, and no content otherwise.
#[get("/threads/{id}/ended")]
pub(super) async fn ended(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<SubthreadId>,
    Query(query): Query<Joined>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let now = one(&web, id).await;
    let works = now
        .as_ref()
        .filter(|entry| entry.phase == SubthreadPhase::Working);
    if let Some(entry) = works {
        let step = entry.step.as_ref();
        if step.map(SubthreadStep::key) == query.step {
            return StatusCode::NO_CONTENT.into_response();
        }
        return running(id, query.before, &query.key, step).into_response();
    }
    let answer = ask(&web, within(id, Request::Thread)).await;
    html! {
        // An out-of-band append alone leaves no replacement for #working
        // to bubble htmx:afterSettle to the chat script.
        div #joined-end hidden {}
        div hx-swap-oob="beforeend:#thread" {
            @match &answer {
                Answer::Thread { turns, .. } => @for each in after(turns, query.before, &query.key) {
                    (turn(each))
                },
                other => (note(other)),
            }
        }
        @if let Some(entry) = &now {
            (early::block(entry, true))
            (unanswered::block(&web, entry, true).await)
        }
    }
    .into_response()
}

/// The turns of the thread before a turn that the page shows.
#[get("/threads/{id}/earlier")]
pub(super) async fn earlier(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<SubthreadId>,
    Query(query): Query<ThreadQuery>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match ask(&web, within(id, Request::History)).await {
        Answer::History { turns } => {
            let end = cursor_end(&turns, query.before, &query.key);
            thread_turns(&turns, Some(end), &format!("{}/earlier", path(id))).into_response()
        }
        other => note(&other).into_response(),
    }
}

/// Sends one message to the thread `id`. Its answer streams as one of the
/// main chat does.
#[post("/threads/{id}/chat")]
pub(super) async fn chat(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<SubthreadId>,
    Form(form): Form<Message>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match web.handle.thread(id).await {
        Ok(thread) => {
            let stream = web.streams.put(thread.chat_live(form.text));
            answer_stream(&format!("/chat/stream/{stream}")).into_response()
        }
        Err(error) => {
            tracing::warn!(%id, error = %format!("{error:#}"), "a side thread did not open");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_whose_calls_are_all_gone_still_shows_a_floor() {
        let spend = |partial| Answer::Spend {
            since_ms: 1,
            models: Vec::new(),
            partial,
            threads: Vec::new(),
        };
        assert_eq!(cost_in(&spend(false)), None, "no call yet");
        assert_eq!(cost_in(&spend(true)).as_deref(), Some("$0.00+"));
    }
    use crate::protocol::Speaker;

    fn turns(texts: &[&str]) -> Vec<Turn> {
        texts
            .iter()
            .map(|text| Turn {
                from: Speaker::Person,
                text: (*text).to_owned(),
            })
            .collect()
    }

    #[test]
    fn the_list_says_what_a_thread_does_and_for_how_long() {
        let entry = SubthreadEntry {
            last_turn_failed: false,
            queued: 0,
            unanswered: 0,
            early_stop: None,
            id: SubthreadId::new(3).unwrap(),
            title: Some(String::from("Docs")),
            phase: SubthreadPhase::Working,
            opener: crate::protocol::SubthreadOpener::Owner,
            project: None,
            model: None,
            created_ms: 0,
            active_ms: 0,
            step: Some(SubthreadStep {
                number: 1,
                about: String::from("Running make"),
                since_ms: now_ms() - 245_000,
            }),
        };
        let shown = link(&entry, None).into_string();
        assert!(
            shown.contains(
                r#"title="Running make (4m)"><span class="about">Running make</span> <span>(4m)</span>"#
            ),
            "{shown}"
        );
    }

    #[test]
    fn a_page_that_waits_for_a_turn_knows_its_tool_call() {
        let id = SubthreadId::new(3).unwrap();
        let step = SubthreadStep {
            number: 7,
            about: String::from("Running <b>"),
            since_ms: 40,
        };
        let shown = running(id, 1, "k", Some(&step)).into_string();
        assert!(
            shown.contains(r#"hx-get="/threads/3/ended?before=1&amp;key=k&amp;step=40-7""#),
            "{shown}"
        );
        assert!(
            shown.contains(r#"data-step="Running &lt;b&gt;" data-call="40-7""#),
            "{shown}"
        );
        // A call that started in the same millisecond is another one.
        let other = SubthreadStep { number: 8, ..step };
        assert!(
            running(id, 1, "k", Some(&other))
                .into_string()
                .contains("step=40-8")
        );
        let thinks = running(id, 1, "k", None).into_string();
        assert!(!thinks.contains("step"), "{thinks}");
    }

    #[test]
    fn a_page_gets_the_turns_after_its_last_one() {
        let all = turns(&["a", "b", "a", "c"]);
        let key = |at: usize| turn_key(&all[at]);
        assert_eq!(after(&all, 0, &key(0)), &all[1..]);
        assert_eq!(after(&all, 2, &key(2)), &all[3..]);
        assert_eq!(after(&all, 3, &key(3)), &[] as &[Turn]);
        // No turn yet, and a turn that left the window.
        assert_eq!(after(&all, 0, ""), &all[..]);
        assert_eq!(after(&all, 0, "gone"), &all[..]);
    }
}
