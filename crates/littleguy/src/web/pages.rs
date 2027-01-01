//! The pages: maud markup, htmx for each action.
//!
//! Every page and action needs the owner in the session. An action sends
//! one [`Request`] through the daemon handle, as `lg` does over the socket,
//! and answers with the section that it changed. So the pages hold no state
//! of their own, and they can do nothing that `lg` cannot. The one exception
//! is a chat answer that waits for its stream (see [`super::streams`]).

use autumn_plugin_markstream::{Markstream, Mode, markstream_head};
use autumn_web::AppState;
use autumn_web::app::AppBuilder;
use autumn_web::assets::PluginAssets;
use autumn_web::htmx::HTMX_JS_PATH;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::http::StatusCode;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use autumn_web::sse::Sse;
use littleguy_core::SubthreadId;
use littleguy_core::code_text::{self, Piece};
use serde::Deserialize;

use super::decisions::Poll;
use super::{Owner, Web};

#[cfg(feature = "ahead")]
mod ahead;
mod answer;
#[cfg(feature = "brief-wait")]
mod brief_wait;
#[cfg(feature = "diary")]
mod diary;
#[cfg(feature = "history-find")]
mod find;
#[cfg(feature = "lately")]
mod lately;
mod metaskill;
#[cfg(feature = "reflexes")]
mod reflexes;
#[cfg(feature = "reversibility")]
mod reversibility;
#[cfg(feature = "rhythm")]
mod rhythm;
mod scripts;
#[cfg(feature = "shelf")]
mod shelf;
#[cfg(feature = "sources")]
mod sources;
mod sql;
#[cfg(feature = "subthreads")]
mod threads;
mod unread;
#[cfg(any(
    feature = "ahead",
    feature = "brief-wait",
    feature = "diary",
    feature = "lately",
    feature = "rhythm",
    feature = "shelf",
    feature = "sources",
))]
mod window;
use crate::client::render;
use crate::protocol::{
    ApprovalEntry, ConnectionEntry, OverlayEntry, PairEntry, PastTurn, PatchEntry, Request,
    Response as Answer, Speaker, Turn,
};

/// The session key that holds the name of the owner who signed in.
pub const OWNER_KEY: &str = "lg.owner";

/// The text for a browser with no owner session.
const SIGN_IN: &str = "Run `lg ui` on this machine and open the link that it prints.";

/// The script of the chat.
const CHAT_JS: &str = "chat.js";

/// The style of every page.
const STYLE_CSS: &str = "lg.css";

/// The script and the style of the pages. The binary holds them, and the app
/// serves them from memory with a hashed URL. The page CSP allows no inline
/// script, so the chat script is a file.
static ASSETS: PluginAssets = PluginAssets::from_files(
    "littleguy",
    &[
        (CHAT_JS, include_bytes!("assets/chat.js")),
        (STYLE_CSS, include_bytes!("assets/lg.css")),
    ],
);

/// Installs the assets of the pages: their own, and the markdown renderer.
#[derive(Debug, Clone, Copy)]
pub struct Assets;

impl autumn_web::plugin::Plugin for Assets {
    fn name(&self) -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("littleguy-pages")
    }

    fn build(self, app: AppBuilder) -> AppBuilder {
        app.plugin_assets(&ASSETS)
            .plugin(autumn_plugin_markstream::MarkstreamPlugin::new())
    }
}

/// The routes of the pages.
#[must_use]
pub fn routes() -> Vec<autumn_web::Route> {
    routes![
        index,
        thread,
        manage,
        workspace,
        history,
        past,
        decide_plan,
        decide_skill,
        accept_flagged_skill,
        accept_flagged_script,
        metaskill::set_metaskill,
        add_skill,
        decide_patch,
        accept_script,
        decide_script,
        login,
        logout,
        chat,
        chat_stream,
        new_conversation,
        chat_pending,
        chat_decide,
        chat_decided,
        chat_extra,
        extra,
        approvals,
        approve,
        deny,
        decided,
        pairs,
        pair,
        unpair,
        overlays,
        overlay,
        propose,
        activate,
        rollback,
        unread::unread,
        unread::news,
        sql::sql_page,
        sql::reset,
    ]
    .into_iter()
    .chain(ahead_routes())
    .chain(lately_routes())
    .chain(diary_routes())
    .chain(rhythm_routes())
    .chain(brief_wait_routes())
    .chain(shelf_routes())
    .chain(reversibility_routes())
    .chain(reflex_routes())
    .chain(sources_routes())
    .chain(thread_routes())
    .collect()
}

/// The routes of the side threads (ADR `a-littleguy-has-side-threads`).
#[cfg(feature = "subthreads")]
fn thread_routes() -> Vec<autumn_web::Route> {
    let pages = routes![
        threads::list,
        threads::open,
        threads::show,
        threads::chat,
        threads::ended,
        threads::earlier,
        threads::rename,
        threads::archive,
        threads::restore,
    ];
    #[cfg(feature = "thread-resend")]
    let pages = pages
        .into_iter()
        .chain(routes![
            threads::unanswered::resend,
            threads::unanswered::dismiss,
        ])
        .collect();
    pages
}

/// No side threads in a build without them.
#[cfg(not(feature = "subthreads"))]
const fn thread_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Ahead page (ADR `the-owner-looks-ahead`).
#[cfg(feature = "ahead")]
fn ahead_routes() -> Vec<autumn_web::Route> {
    let page = routes![ahead::ahead_page];
    #[cfg(feature = "ahead-ics")]
    let page = page
        .into_iter()
        .chain(routes![ahead::ahead_calendar])
        .collect();
    page
}

/// No Ahead page in a build without the look-ahead list.
#[cfg(not(feature = "ahead"))]
const fn ahead_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Lately page (ADR `the-owner-looks-back`).
#[cfg(feature = "lately")]
fn lately_routes() -> Vec<autumn_web::Route> {
    routes![lately::lately_page]
}

/// No Lately page in a build without the look-back list.
#[cfg(not(feature = "lately"))]
const fn lately_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Diary page (ADR `the-owner-reads-the-diary`).
#[cfg(feature = "diary")]
fn diary_routes() -> Vec<autumn_web::Route> {
    routes![diary::diary_page]
}

/// No Diary page in a build without the diary.
#[cfg(not(feature = "diary"))]
const fn diary_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Rhythm page (ADR `the-owner-sees-when-they-write`).
#[cfg(feature = "rhythm")]
fn rhythm_routes() -> Vec<autumn_web::Route> {
    routes![rhythm::rhythm_page]
}

/// No Rhythm page in a build without the rhythm.
#[cfg(not(feature = "rhythm"))]
const fn rhythm_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Brief wait page (ADR `the-brief-meets-the-owner`).
#[cfg(feature = "brief-wait")]
fn brief_wait_routes() -> Vec<autumn_web::Route> {
    routes![brief_wait::brief_wait_page]
}

/// No Brief wait page in a build without the brief wait.
#[cfg(not(feature = "brief-wait"))]
const fn brief_wait_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Shelf page (ADR
/// `the-owner-sees-which-skills-earn-their-place`).
#[cfg(feature = "shelf")]
fn shelf_routes() -> Vec<autumn_web::Route> {
    routes![shelf::shelf_page]
}

/// No Shelf page in a build without the shelf.
#[cfg(not(feature = "shelf"))]
const fn shelf_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Reversibility page (ADR
/// `write-reversibility-in-shadow`).
#[cfg(feature = "reversibility")]
fn reversibility_routes() -> Vec<autumn_web::Route> {
    routes![
        reversibility::reversibility_page,
        reversibility::reversibility_clear
    ]
}

/// No Reversibility page in a build without reversibility.
#[cfg(not(feature = "reversibility"))]
const fn reversibility_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The routes of the Reflexes page (ADR `a-reflex-answers-a-move`).
#[cfg(feature = "reflexes")]
fn reflex_routes() -> Vec<autumn_web::Route> {
    routes![
        reflexes::reflexes_page,
        reflexes::set_reflex,
        reflexes::try_reflex,
        reflexes::try_draft
    ]
}

/// No Reflexes page in a build without reflexes.
#[cfg(not(feature = "reflexes"))]
const fn reflex_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The route of the Sources page (ADR
/// `the-owner-sees-what-the-assistant-reads`).
#[cfg(feature = "sources")]
fn sources_routes() -> Vec<autumn_web::Route> {
    routes![sources::sources_page]
}

/// No Sources page in a build without the sources.
#[cfg(not(feature = "sources"))]
const fn sources_routes() -> Vec<autumn_web::Route> {
    Vec::new()
}

/// The web state of the app.
fn web(state: &AppState) -> Option<std::sync::Arc<Web>> {
    state.extension::<Web>()
}

/// The owner whose session this is, or the answer that refuses the
/// request. The session holds the name of the owner who signed in.
async fn signed(
    state: &AppState,
    session: &Session,
    fragment: bool,
) -> Result<Owner, Box<Response>> {
    let Some(name) = session.get(OWNER_KEY).await else {
        return Err(Box::new(unsigned(fragment)));
    };
    let Some(web) = web(state) else {
        return Err(Box::new(broken()));
    };
    web.owner(&name)
        .cloned()
        .ok_or_else(|| Box::new(unsigned(fragment)))
}

/// The answer for a request with no owner session.
fn unsigned(fragment: bool) -> Response {
    let body = if fragment {
        html! { p.error { (SIGN_IN) } }
    } else {
        page(
            "Sign in",
            None,
            &html! { div.signin { h1 { "littleguy" } p { (SIGN_IN) } } },
        )
    };
    (StatusCode::UNAUTHORIZED, body).into_response()
}

/// The answer when the app has no web state.
fn broken() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        html! { p.error { "the daemon does not serve these pages" } },
    )
        .into_response()
}

/// A whole page with `body`. With a CSRF token, every htmx request sends it.
fn page(title: &str, csrf: Option<&str>, body: &Markup) -> Markup {
    let headers = csrf.map(|token| format!("{{\"X-CSRF-Token\": \"{token}\"}}"));
    html! {
        (maud::DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " - littleguy" }
                (ASSETS.stylesheet_tag(STYLE_CSS))
                (markstream_head())
                script src=(HTMX_JS_PATH) defer {}
                (ASSETS.deferred_script_tag(CHAT_JS))
            }
            body hx-headers=[headers] { (body) }
        }
    }
}

/// Asks the daemon, and turns a failure into an answer for the page.
async fn ask(web: &Owner, request: Request) -> Answer {
    web.handle
        .ask(request)
        .await
        .unwrap_or_else(|error| Answer::Error {
            message: format!("{error:#}"),
        })
}

/// One line of text for an answer, with its class.
///
/// Three cases look different: an answer, something that is off in this
/// daemon (muted, with how to turn it on), and a failure (red).
fn note(answer: &Answer) -> Markup {
    if let Answer::Off { message } = answer {
        return html! { p.off { span.tag { "off" } " " (message) } };
    }
    let (text, ok) = render(answer);
    let class = if ok { "note" } else { "error" };
    html! { p class=(class) { (text) } }
}

/// The bar on top of each page of the owner, with `current` marked and
/// `count` news turns on the Chat badge. The chat polls its own news, so
/// only the other pages poll the badge.
fn bar(csrf: &str, current: &str, count: u64) -> Markup {
    let mark = |path: &str| (path == current).then_some("page");
    html! {
        header.bar {
            h1 { a href="/" { "littleguy" } }
            nav {
                a href="/" aria-current=[mark("/")] { "Chat" (unread::badge(count, current != "/", false)) }
                a href="/workspace" aria-current=[mark("/workspace")] { "Workspace" }
                a href="/history" aria-current=[mark("/history")] { "History" }
                a href="/manage" aria-current=[mark("/manage")] { "Manage" }
                form method="post" action="/logout" {
                    input type="hidden" name="_csrf" value=(csrf);
                    button type="submit" { "Sign out" }
                }
            }
        }
    }
}

/// The alert that the memory is off although the config turns it on (ADR
/// `a-memory-that-does-not-open`). It shows nothing when the memory works.
/// Without it, the owner chats with an assistant that forgets, and only the
/// log says so (issue #493).
fn memory_alert(web: &Owner) -> Markup {
    let down = web.handle.memory_down();
    html! {
        @if let Some(why) = down {
            div #memory-down.alert role="alert" {
                strong { "The memory is off." }
                " It did not open at the start, so the assistant remembers nothing new. \
                 Fix the cause, then start lg again."
                p.error { (why) }
            }
        }
    }
}

/// One turn of the thread. The assistant writes markdown, so its turn
/// renders as markdown, and raw HTML in it shows as text. A person's turn
/// shows as it was typed.
fn turn(turn: &Turn) -> Markup {
    match turn.from {
        Speaker::Person => html! { div.msg.you { div.body { (turn.text) } } },
        Speaker::Assistant => answer_turn(&turn.text, true),
        // A heartbeat or a brief: the same answer, with a label.
        Speaker::Unprompted => html! {
            p.unprompted { "littleguy, on its own" }
            (answer_turn(&turn.text, true))
        },
    }
}

/// One kept news turn that left the window before the owner looked. It
/// shows at the end of the thread, so the owner sees it.
pub(super) fn earlier_turn(text: &str) -> Markup {
    html! {
        div.earlier {
            p.unprompted { "littleguy, on its own, earlier" }
            (answer_turn(text, true))
        }
    }
}

/// The style of an answer: markdown in a chat bubble.
fn answer_markdown(markdown: Markstream) -> Markup {
    let markdown = markdown.mode(Mode::Chat).class("markstream body");
    html! { div.msg.lg { (markdown) } }
}

/// The place of an answer that streams from `src`. The chat script reads
/// the stream and adds a bubble from the template for each model call
/// (ADR 0058). A template holds no live markup, so markstream mounts
/// nothing in it.
fn answer_stream(src: &str) -> Markup {
    html! {
        div.answer data-lg-stream=(src) {
            template { (answer_markdown(Markstream::new(""))) }
        }
    }
}

/// One answer of the assistant, or an error in its place.
fn answer_turn(text: &str, ok: bool) -> Markup {
    if ok {
        answer_markdown(Markstream::new(text))
    } else {
        html! { div.msg.lg.error { div.body { (text) } } }
    }
}

/// Where the owner comes from.
#[derive(Debug, Deserialize)]
struct Origin {
    /// The side thread that goes to the main chat.
    from: Option<littleguy_core::SubthreadId>,
}

impl Origin {
    /// The text that waits in the box. The owner reads it and sends it, so
    /// a link sends nothing.
    fn draft(&self) -> String {
        self.from
            .map(|id| crate::threads_command::to_main(id, ""))
            .unwrap_or_default()
    }
}

/// The page of the owner: the conversation, and the box to write in.
#[get("/")]
async fn index(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(origin): Query<Origin>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    // One read gives the thread and the kept news that left its window.
    let thread = ask(&web, Request::Thread).await;
    // The owner sees the thread now, so its news is no longer new.
    let (mark, read) = match &thread {
        Answer::Thread { turns, kept, .. } => (crate::unread::mark_of(turns), *kept),
        _ => (crate::unread::mark_of(&[]), 0),
    };
    let seen = matches!(thread, Answer::Thread { .. }) && unread::see(&web, &mark, read).await;
    let count = if seen { 0 } else { unread::count(&web).await };
    let pending = pending(&web, None).await;
    #[cfg(feature = "subthreads")]
    let beside = threads::beside(&web, csrf.token(), None).await;
    #[cfg(not(feature = "subthreads"))]
    let beside = html! {};
    let body = html! {
        (bar(csrf.token(), "/", count))
        (memory_alert(&web))
        div.room {
            (beside)
            (conversation(&Room {
                head: None,
                turns: &html! {
                    @match &thread {
                        Answer::Thread { turns, earlier, .. } if turns.is_empty() && earlier.is_empty() => p.empty { "Say hi to littleguy." },
                        Answer::Thread { turns, earlier, .. } => {
                            (thread_turns(turns, None, "/thread"))
                            @for row in earlier { (earlier_turn(&row.text)) }
                        }
                        other => (note(other)),
                    }
                },
                pending: &pending,
                polls: &unread::poller(&mark, read, 0, false),
                send: Some("/chat"),
                draft: &origin.draft(),
                hints: &html! {
                    // The thread starts over in place. Memory, notes and the
                    // workspace stay.
                    " · "
                    button.quiet type="button" hx-post="/new" hx-target="#thread"
                        hx-swap="innerHTML" { "New conversation" }
                    // The chat script shows it where the browser can
                    // notify, and asks for the permission on a click.
                    button.quiet #notify type="button" hidden { "Notify me of news" }
                },
            }))
        }
    };
    page(&unread::titled("Chat", count), Some(csrf.token()), &body).into_response()
}

/// One conversation of a page: the main chat or a side thread.
struct Room<'a> {
    /// What stands above the turns.
    head: Option<&'a Markup>,
    /// The turns, or why there are none.
    turns: &'a Markup,
    /// The cards of the calls that wait.
    pending: &'a Markup,
    /// The elements that ask for what comes next.
    polls: &'a Markup,
    /// Where a message goes. `None` for a conversation that takes none.
    send: Option<&'a str>,
    /// The text that waits in the box.
    draft: &'a str,
    /// What stands after the key hints.
    hints: &'a Markup,
}

/// What `name` does until its answer: whether it thinks or works, and its
/// last tool calls (ADR `the-chat-says-what-it-does`). The chat script
/// fills it.
fn status_line(name: &str) -> Markup {
    let thinking = format!("{name} is thinking…");
    let working = format!("{name} is working…");
    html! {
        div #thinking aria-hidden="true" data-thinking=(thinking) data-working=(working) {
            div.now {
                span.dot {} span.dot {} span.dot {}
                span.label { (thinking) }
            }
            p.earlier {}
            ul.steps {}
        }
    }
}

/// The view of `room`: its turns, and the box to write in.
fn conversation(room: &Room<'_>) -> Markup {
    html! {
        main.chat {
            @if let Some(head) = room.head { (head) }
            // The thread holds no control, so only Chromium lets the
            // keyboard scroll it without a tab stop. The name says what
            // the tab stop is.
            div #scroller tabindex="0" role="region" aria-label="Conversation" {
                div #thread aria-live="polite" { (room.turns) }
                (room.pending)
                (status_line("littleguy"))
                (room.polls)
            }
            @if let Some(send) = room.send {
                div.composer-wrap {
                    // A send that fails says why here, and the text goes
                    // back in the box. htmx swaps no failed answer, so the
                    // chat script fills it. It stays empty, and so in
                    // place, for the alert to read out its text.
                    p #send-error.error role="alert" {}
                    // The chat script shows the dots and locks the button
                    // until the answer settles.
                    form #composer hx-post=(send) hx-target="#thread" hx-swap="beforeend" {
                        textarea name="text" rows="1" required aria-label="Message"
                            placeholder="Message littleguy" { (room.draft) }
                        button type="submit" { "Send" }
                    }
                    div.hint {
                        "Enter sends · Shift+Enter adds a line"
                        (room.hints)
                    }
                }
            }
        }
    }
}

/// The turns that one read of the thread shows. A long conversation opens
/// at its end, and the older turns load as the owner scrolls up.
const THREAD_WINDOW: usize = 40;

/// The turns `start..end` of `count` to show for a read that ends at
/// `end`: at most [`THREAD_WINDOW`] of them, the last ones before it.
pub(super) fn thread_window(count: usize, end: Option<usize>) -> std::ops::Range<usize> {
    let end = end.map_or(count, |end| end.min(count));
    end.saturating_sub(THREAD_WINDOW)..end
}

/// The key of a turn: a hash of who wrote it and its text. The thread is
/// a rolling transcript, so an index moves as old turns leave it. The key
/// finds the same turn again.
pub(super) fn turn_key(turn: &Turn) -> String {
    format!(
        "{:016x}",
        crate::fnv::fnv1a(&format!("{:?}\n{}", turn.from, turn.text))
    )
}

/// Where a read before the turn `index` with the key `key` ends now: at
/// the turn with that key nearest to `index`. A turn that left the
/// transcript has no older turns left, so the read ends at 0.
pub(super) fn cursor_end(turns: &[Turn], index: usize, key: &str) -> usize {
    turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| turn_key(turn) == key)
        .map(|(at, _)| at)
        .min_by_key(|at| at.abs_diff(index))
        .unwrap_or(0)
}

/// The turns of `turns` that end at `end`, with a button for the older
/// ones above them. The chat script presses it when the owner scrolls
/// near the top, and the answer of `src` takes its place.
fn thread_turns(turns: &[Turn], end: Option<usize>, src: &str) -> Markup {
    let shown = thread_window(turns.len(), end);
    html! {
        @if let Some(first) = turns.get(shown.start).filter(|_| shown.start > 0) {
            button.quiet.older type="button"
                hx-get=(format!("{src}?before={}&key={}", shown.start, turn_key(first)))
                hx-trigger="click, lg-older" hx-target="this" hx-swap="outerHTML"
                hx-disabled-elt="this" {
                "Earlier messages"
            }
        }
        @for each in &turns[shown] { (turn(each)) }
    }
}

/// The query of a thread read: the index and the key of the first turn
/// that the page shows.
#[derive(Debug, Deserialize)]
struct ThreadQuery {
    before: usize,
    key: String,
}

/// The turns of the conversation before a turn that the page shows, for
/// the chat to put above it.
#[get("/thread")]
async fn thread(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<ThreadQuery>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match ask(&web, Request::History).await {
        Answer::History { turns } => {
            let end = cursor_end(&turns, query.before, &query.key);
            thread_turns(&turns, Some(end), "/thread").into_response()
        }
        other => note(&other).into_response(),
    }
}

/// One read-only page that Manage links to.
struct ManageLink {
    /// Whether the build has the page.
    on: bool,
    /// The heading of its section.
    heading: &'static str,
    /// The path of the page.
    href: &'static str,
    /// The text of the link.
    link: &'static str,
    /// The rest of the line, after the link.
    rest: &'static str,
}

/// The read-only pages that Manage links to, in the order it shows them.
const MANAGE_LINKS: [ManageLink; 10] = [
    ManageLink {
        on: cfg!(feature = "ahead"),
        heading: "Ahead",
        href: "/ahead",
        link: "What wakes littleguy next",
        rest: ": the booked wakes, the goal checks, the brief and the heartbeat.",
    },
    ManageLink {
        on: cfg!(feature = "lately"),
        heading: "Lately",
        href: "/lately",
        link: "What littleguy did on its own",
        rest: ": each tick of the heartbeat, the brief and the booked wakes, and which ones spent a model call.",
    },
    ManageLink {
        on: cfg!(feature = "diary"),
        heading: "Diary",
        href: "/diary",
        link: "What each day cost",
        rest: ": the model calls and their cost for each day, beside the ticks that ran on their own.",
    },
    ManageLink {
        on: cfg!(feature = "rhythm"),
        heading: "Rhythm",
        href: "/rhythm",
        link: "When you write",
        rest: ": your turns by weekday and hour, and the quiet hours that the heartbeat could keep.",
    },
    ManageLink {
        on: cfg!(feature = "shelf"),
        heading: "Shelf",
        href: "/shelf",
        link: "Which skills earn their place",
        rest: ": each kept skill beside the conversations that read it, and what the idle ones cost each prompt.",
    },
    ManageLink {
        on: cfg!(feature = "sources"),
        heading: "Sources",
        href: "/sources",
        link: "What the assistant reads on the web",
        rest: ": each host that web_fetch read, the pages that came back thin, and whether a browser would help.",
    },
    ManageLink {
        on: cfg!(feature = "reflexes"),
        heading: "Reflexes",
        href: "/reflexes",
        link: "What the assistant gets unasked",
        rest: ": each short text that joins the result of a tool call, whether it changes anything, and its switch.",
    },
    ManageLink {
        on: cfg!(feature = "reversibility"),
        heading: "Reversibility",
        href: "/reversibility",
        link: "What enforce would stop",
        rest: ": each tool call by its class, and the calls that a stricter gate would have asked or denied, counted in shadow.",
    },
    ManageLink {
        on: cfg!(feature = "brief-wait"),
        heading: "Brief wait",
        href: "/brief-wait",
        link: "How long the brief waits",
        rest: ": each morning, the brief beside your first turn, and the time that has it ready just before you.",
    },
    ManageLink {
        on: true,
        heading: "SQL",
        href: "/sql",
        link: "SQL profile",
        rest: ": the slow queries and the query plans of this littleguy.",
    },
];

/// The sections of Manage that link to each read-only page of the build.
fn manage_links() -> Markup {
    html! {
        @for view in MANAGE_LINKS.iter().filter(|view| view.on) {
            section {
                h2 { (view.heading) }
                p { a href=(view.href) { (view.link) } (view.rest) }
            }
        }
    }
}

/// The page of approvals, pairing, refine and connections.
#[get("/manage")]
async fn manage(State(state): State<AppState>, session: Session, csrf: CsrfToken) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let approvals = approvals_section(&web, None).await;
    let pairs = pairs_section(&web, None).await;
    let overlays = overlays_section(&web, None).await;
    let connections = connections_section(&web).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/manage", count))
        (memory_alert(&web))
        main.manage {
            (approvals)
            (pairs)
            (overlays)
            (connections)
            (manage_links())
        }
    };
    page(&unread::titled("Manage", count), Some(csrf.token()), &body).into_response()
}

/// What the workspace page opens: a tab, and a file or an item in it.
#[derive(Debug, Deserialize)]
struct Open {
    tab: Option<String>,
    path: Option<String>,
    id: Option<i64>,
    /// A skill, by name.
    name: Option<String>,
    /// Any value opens the form of a new skill on the skills tab, filled
    /// with the skill `name` when one has it (ADR 0067).
    new: Option<String>,
}

/// A tab of the workspace page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    /// The files of the workspace.
    Files,
    /// The goals, proposed and active.
    Goals,
    /// The open ideas.
    Ideas,
    /// The notes of the assistant.
    Notes,
    /// The entries that left a memory block (ADR `memory-makes-room`).
    Memory,
    /// The skills, and the drafts that wait.
    Skills,
    /// The patches of the assistant (ADR 0042).
    Patches,
    /// The saved scripts and their run log (ADR 0046).
    Scripts,
}

impl Tab {
    /// The tab that `name` names. Anything else is the files.
    fn parse(name: Option<&str>) -> Self {
        match name {
            Some("goals") => Self::Goals,
            Some("ideas") => Self::Ideas,
            Some("notes") => Self::Notes,
            Some("memory") => Self::Memory,
            Some("skills") => Self::Skills,
            Some("patches") => Self::Patches,
            Some("scripts") => Self::Scripts,
            _ => Self::Files,
        }
    }

    /// The URL of the tab, with item `id` open.
    fn url(self, id: Option<i64>) -> String {
        let tab = match self {
            Self::Files => return String::from("/workspace"),
            Self::Goals => "goals",
            Self::Ideas => "ideas",
            Self::Notes => "notes",
            Self::Memory => "memory",
            Self::Skills => "skills",
            Self::Patches => "patches",
            Self::Scripts => "scripts",
        };
        id.map_or_else(
            || format!("/workspace?tab={tab}"),
            |id| format!("/workspace?tab={tab}&id={id}"),
        )
    }
}

/// The URL of the workspace page with `path` open.
fn workspace_url(path: &str) -> String {
    let mut url = String::from("/workspace?path=");
    url.extend(form_urlencoded::byte_serialize(path.as_bytes()));
    url
}

/// The URL of the notes tab with the note `name` open.
fn note_url(name: &str) -> String {
    let mut url = String::from("/workspace?tab=notes&name=");
    url.extend(form_urlencoded::byte_serialize(name.as_bytes()));
    url
}

/// The URL of the skills tab with the skill `name` open.
pub(super) fn skill_url(name: &str) -> String {
    let mut url = String::from("/workspace?tab=skills&name=");
    url.extend(form_urlencoded::byte_serialize(name.as_bytes()));
    url
}

/// The id of the list link that opens `url`. The link swaps its own list,
/// and htmx then gives the focus to the new element with the id of the old
/// one. Without it, the keyboard starts again at the top of the page. A
/// note name can hold spaces, which an id cannot, so the id is a hash.
fn link_id(url: &str) -> String {
    format!("open-{:016x}", crate::fnv::fnv1a(url))
}

/// The tabs of the workspace page, with `current` marked and with what
/// waits for the owner on each one. The page asks for the counts alone, so
/// a view reads no listing but its own. With `oob`, an htmx answer swaps
/// the tabs too, so the counts stay right after a decision. The patches and
/// scripts tabs show only when they are on.
async fn tabs(web: &Owner, current: Tab, oob: bool) -> Markup {
    let (goals, skills, patches, scripts) = match ask(web, Request::TabCounts).await {
        Answer::TabCounts {
            goals,
            skills,
            patches,
            scripts,
        } => (goals, skills, patches, scripts),
        _ => (0, 0, None, None),
    };
    let mark = |tab: Tab| (tab == current).then_some("page");
    html! {
        nav #tabs.tabs aria-label="Workspace" hx-swap-oob=[oob.then_some("true")] {
            a href=(Tab::Files.url(None)) aria-current=[mark(Tab::Files)] { "Files" }
            a href=(Tab::Goals.url(None)) aria-current=[mark(Tab::Goals)] {
                "Goals"
                @if goals > 0 { span.count title="waiting for you" { (goals) " waiting" } }
            }
            a href=(Tab::Ideas.url(None)) aria-current=[mark(Tab::Ideas)] { "Ideas" }
            a href=(Tab::Notes.url(None)) aria-current=[mark(Tab::Notes)] { "Notes" }
            a href=(Tab::Memory.url(None)) aria-current=[mark(Tab::Memory)] { "Memory" }
            a href=(Tab::Skills.url(None)) aria-current=[mark(Tab::Skills)] {
                "Skills"
                @if skills > 0 { span.count title="drafts wait for you" { (skills) " waiting" } }
            }
            @if let Some(waiting) = patches {
                a href=(Tab::Patches.url(None)) aria-current=[mark(Tab::Patches)] {
                    "Patches"
                    @if waiting > 0 { span.count title="patches wait for you" { (waiting) " waiting" } }
                }
            }
            @if let Some(waiting) = scripts {
                a href=(Tab::Scripts.url(None)) aria-current=[mark(Tab::Scripts)] {
                    "Scripts"
                    @if waiting > 0 { span.count title="scripts wait for you" { (waiting) " waiting" } }
                }
            }
        }
    }
}

/// The files of the assistant workspace, its goals and its ideas, one tab
/// at a time. Each tab is a list and the item that is open. A link loads
/// the whole page, so the page works without a script. With htmx, a click
/// swaps only the open item.
#[get("/workspace")]
async fn workspace(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(open): Query<Open>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let tab = Tab::parse(open.tab.as_deref());
    let view = match tab {
        Tab::Files => files_view(&web, open.path.as_deref()).await,
        Tab::Goals | Tab::Ideas => plans_view(tab, &ask(&web, Request::Plans).await, open.id, None),
        Tab::Notes => notes_view(&ask(&web, Request::Notes).await, open.name.as_deref()),
        Tab::Memory => memory_view(&ask(&web, Request::MemoryLeft).await),
        Tab::Skills if open.new.is_some() => {
            let skills = ask(&web, Request::Skills).await;
            let form = SkillForm::of(&skills, open.name.as_deref());
            skills_view(&skills, None, None, None, Some(&form))
        }
        Tab::Skills => {
            let skills = ask(&web, Request::Skills).await;
            skills_view(&skills, open.id, open.name.as_deref(), None, None)
        }
        Tab::Patches => patches_view(&ask(&web, Request::Patches).await, open.id, None),
        Tab::Scripts => {
            let scripts = ask(&web, Request::Scripts).await;
            scripts::view(&scripts, open.id, open.name.as_deref(), None)
        }
    };
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/workspace", count))
        (memory_alert(&web))
        main.workspace {
            (tabs(&web, tab, false).await)
            (view)
        }
    };
    page(
        &unread::titled("Workspace", count),
        Some(csrf.token()),
        &body,
    )
    .into_response()
}

/// The files tab: the files, and the one at `path`.
async fn files_view(web: &Owner, path: Option<&str>) -> Markup {
    let files = ask(web, Request::Workspace).await;
    let file = match path {
        Some(path) => Some(
            ask(
                web,
                Request::WorkspaceFile {
                    path: path.to_owned(),
                },
            )
            .await,
        ),
        None => None,
    };
    html! {
        div.split {
            nav.files aria-label="Files" {
                @match &files {
                    Answer::Workspace { files } if files.is_empty() => {
                        p.note { "The workspace is empty. littleguy keeps files here with its file tools." }
                    }
                    Answer::Workspace { files } => ul {
                        @for file in files {
                            @let current = (path == Some(file.path.as_str())).then_some("page");
                            li {
                                a href=(workspace_url(&file.path)) aria-current=[current]
                                    hx-get=(workspace_url(&file.path)) hx-select="#file"
                                    hx-target="#file" hx-swap="outerHTML" hx-push-url="true" {
                                    span.path { (file.path) }
                                    span.size { (file.bytes) " B" }
                                }
                            }
                        }
                    },
                    other => (note(other)),
                }
            }
            (open_file(file.as_ref()))
        }
    }
}

/// The query of the History page.
#[derive(Debug, Deserialize)]
struct HistoryQuery {
    /// The words to find (ADR `the-owner-finds-a-past-conversation`). A
    /// repeated `find` is no error: the first value that is not blank
    /// counts (issue #287). The find only reads, so the page can ignore the
    /// other values.
    #[serde(default)]
    find: Vec<String>,
}

/// The past conversations of the web and the CLI, newest first (ADR
/// 0039). The page says how long they stay, so a short list never looks
/// like lost history. With `find`, it lists the turns that hold the words
/// instead.
#[get("/history")]
async fn history(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let words = query
        .find
        .into_iter()
        .find(|words| !words.trim().is_empty());
    let count = unread::count(&web).await;
    if let Some(found) = found_past(&web, words.as_deref()).await {
        let body = html! {
            (bar(csrf.token(), "/history", count))
            (memory_alert(&web))
            main.history { (found) }
        };
        return page(&unread::titled("History", count), Some(csrf.token()), &body).into_response();
    }
    let listing = ask(&web, Request::Conversations).await;
    let body = html! {
        (bar(csrf.token(), "/history", count))
        (memory_alert(&web))
        main.history {
            (find_box(None))
            @match &listing {
                Answer::Conversations { entries, keep_days, partial, .. } => {
                    p.note.keep { (crate::client::keep_line(*keep_days)) }
                    @if entries.is_empty() {
                        p.empty { "No conversation yet." }
                    } @else {
                        ul.conversations {
                            @for (index, entry) in entries.iter().enumerate() {
                                @let oldest = index + 1 == entries.len();
                                @let href = if entry.live { String::from("/") } else { format!("/history/{}", entry.id) };
                                li {
                                    a href=(href) {
                                        span.title { (title_of(&entry.first_text)) }
                                        span.meta {
                                            (when(entry.started_ms)) " · " (entry.turns)
                                            @if entry.turns == 1 { " turn" } @else { " turns" }
                                            @if entry.live { " · " strong { "now" } }
                                        }
                                        @if *partial && oldest {
                                            span.partial { "Began before the window: its first turns are gone." }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                other => (note(other)),
            }
        }
    };
    page(&unread::titled("History", count), Some(csrf.token()), &body).into_response()
}

/// The find box with the turns that hold `words`. `None` with no words,
/// so the page lists the conversations.
#[cfg(feature = "history-find")]
async fn found_past(web: &Owner, words: Option<&str>) -> Option<Markup> {
    let words = words?;
    let found = find::found(web, words).await;
    Some(html! { (find::find_box(Some(words))) (found) })
}

/// A build without the find lists the conversations for any query.
#[cfg(not(feature = "history-find"))]
#[expect(
    clippy::unused_async,
    reason = "the build with the find asks the daemon, which waits"
)]
async fn found_past(_web: &Owner, _words: Option<&str>) -> Option<Markup> {
    None
}

/// The find box of the History page, in a build with the find.
#[cfg(feature = "history-find")]
fn find_box(words: Option<&str>) -> Markup {
    find::find_box(words)
}

/// No find box in a build without the find.
#[cfg(not(feature = "history-find"))]
fn find_box(_words: Option<&str>) -> Markup {
    html! {}
}

/// The first text of a conversation as its title: one line, cut for the
/// list. The page of the conversation shows it whole.
fn title_of(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(120) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// One past conversation, read only: the same thread as the chat, with no
/// box to write in. It cannot go on; a new message goes to the chat.
#[get("/history/{id}")]
async fn past(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Path(id): Path<i64>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Conversation { id }).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/history", count))
        (memory_alert(&web))
        main.chat.past {
            p.note.past-head {
                a href="/history" { "← All conversations" }
                " · Read only. A new message goes to the "
                a href="/" { "chat" } "."
            }
            // A tab stop, so the keyboard scrolls the thread, as on the chat.
            div #scroller tabindex="0" role="region" aria-label="Conversation" {
                div #thread {
                    @match &answer {
                        Answer::Conversation { turns, .. } => @for each in turns { (past_turn(each)) },
                        other => (note(other)),
                    }
                }
            }
        }
    };
    page(&unread::titled("History", count), Some(csrf.token()), &body).into_response()
}

/// `text` with a mark in place of each code point that does not show
/// (issue 119). A mark is a `span.hidden-char` with the text of
/// `lg script show`. Its box makes it different from text that only looks
/// like a mark.
fn marked(text: &str) -> Markup {
    html! {
        @for piece in code_text::pieces(text) {
            @match piece {
                Piece::Plain(plain) => (plain),
                Piece::Hidden(c) => {
                    @let point = format!("U+{:04X}", u32::from(c));
                    @let label = format!("hidden character {point}");
                    span.hidden-char role="img" title=(label) aria-label=(label) {
                        "<" (point) ">"
                    }
                }
            }
        }
    }
}

/// One turn of a past conversation: as the chat shows it, with each tool
/// call folded away. A tool result is outside text, so it shows as plain
/// text, never as markdown.
fn past_turn(turn: &PastTurn) -> Markup {
    match turn.from {
        Speaker::Person => html! { div.msg.you { div.body { (turn.text) } } },
        Speaker::Assistant | Speaker::Unprompted => html! {
            @if !turn.text.is_empty() { (answer_turn(&turn.text, !turn.failed)) }
            @for call in &turn.calls {
                details.call {
                    summary { "Called " code { (call.tool) } }
                    pre.arguments { (marked(&call.arguments)) }
                    @if let Some(result) = &call.result {
                        pre.result { (marked(result)) }
                    }
                }
            }
        },
    }
}

/// An epoch millisecond as a short UTC time.
fn when(ms: i64) -> String {
    crate::stamp::from_millis(ms).map_or_else(String::new, |at| {
        at.strftime("%b %-d, %H:%M UTC").to_string()
    })
}

/// Text that the assistant wrote, rendered as markdown. Raw HTML in it
/// shows as text.
fn markdown(text: &str) -> Markup {
    html! { (Markstream::new(text).mode(Mode::Docs).class("markstream doc")) }
}

/// The notes of a goal or an idea, oldest first, each as markdown.
fn plan_notes(heading: &str, notes: &[crate::protocol::PlanNote]) -> Markup {
    html! {
        @if !notes.is_empty() {
            h3 { (heading) }
            ol.notes {
                @for note in notes {
                    li { p.at { (when(note.at_ms)) } (markdown(&note.text)) }
                }
            }
        }
    }
}

/// A button that sends the owner's `decision` on `id`, and swaps the open
/// view with the answer.
fn decide_button(decision: &str, id: i64, label: &str) -> Markup {
    html! {
        button hx-post=(format!("/plans/{decision}/{id}")) hx-target="#plan-view" hx-swap="outerHTML" {
            (label)
        }
    }
}

/// One goal, as a document. A proposed goal waits for the owner, as a
/// refine overlay does.
fn goal_doc(goal: &crate::protocol::GoalEntry) -> Markup {
    let proposed = goal.status == "proposed";
    html! {
        article.doc {
            header {
                h2 { span.id { "#" (goal.id) } " " (goal.title) }
                div.actions {
                    @if proposed {
                        (decide_button("accept", goal.id, "Accept"))
                        (decide_button("decline", goal.id, "Decline"))
                    } @else {
                        (decide_button("drop-goal", goal.id, "Drop"))
                    }
                }
            }
            p.meta {
                @if proposed { span.tag { "waiting for you" } } @else { span.tag.active { "active" } }
                @if let Some(idea) = goal.idea {
                    " · from " a href=(Tab::Ideas.url(Some(idea))) { "idea #" (idea) }
                }
                " · "
                @match (goal.check_every_minutes, goal.next_check_ms) {
                    (Some(every), Some(next)) => { "checks every " (every) " min, next " (when(next)) }
                    (Some(every), None) => { "checks every " (every) " min once accepted" }
                    _ => { "no checks" }
                }
            }
            h3 { "Why" }
            (markdown(&goal.why))
            (plan_notes("Progress", &goal.notes))
        }
    }
}

/// One idea, as a document. littleguy concludes an idea that its research
/// answered; the owner reopens it when they disagree (ADR 0041).
fn idea_doc(idea: &crate::protocol::IdeaEntry, answered: bool) -> Markup {
    html! {
        article.doc {
            header {
                h2 { span.id { "#" (idea.id) } " " (idea.title) }
                div.actions {
                    @if answered { (decide_button("reopen-idea", idea.id, "Reopen")) }
                    (decide_button("drop-idea", idea.id, "Drop"))
                }
            }
            p.meta {
                @if answered { span.tag { "answered" } " · " }
                "filed " (when(idea.created_ms))
            }
            (markdown(&idea.body))
            (plan_notes("Research", &idea.notes))
        }
    }
}

/// The notes tab: the notes by name, and the note `name`, or the first.
/// The owner reads them here; littleguy writes them. Each name shows its
/// hidden characters as marks, in its own `bdi`. So a name from before
/// issue 141 cannot change the order of the text around it.
fn notes_view(notes: &Answer, name: Option<&str>) -> Markup {
    html! {
        div #plan-view.split {
            @match notes {
                Answer::Notes { notes } => {
                    @let open = name.and_then(|name| notes.iter().find(|n| n.name == name)).or_else(|| notes.first());
                    nav.files aria-label="Notes" {
                        @if notes.is_empty() {
                            p.note { "No notes yet. littleguy writes them as it learns, also on a heartbeat." }
                        }
                        ul {
                            @for note in notes {
                                @let current = open.is_some_and(|o| o.name == note.name);
                                @let url = note_url(&note.name);
                                li {
                                    a id=(link_id(&url)) href=(url) aria-current=[current.then_some("page")]
                                        hx-get=(url) hx-select="#plan-view" hx-target="#plan-view"
                                        hx-swap="outerHTML" hx-push-url="true" {
                                        span.path { bdi { (marked(&note.name)) } }
                                        span.size { (note.text.chars().count()) " chars" }
                                    }
                                }
                            }
                        }
                    }
                    section #file {
                        @match open {
                            Some(note) => article.doc {
                                header { h2 { bdi { (marked(&note.name)) } } }
                                p.meta { "changed " (when(note.updated_ms)) }
                                (markdown(&note.text))
                            },
                            None => p.note { "Nothing to open." },
                        }
                    }
                }
                other => section #file.wide { (note(other)) },
            }
        }
    }
}

/// The memory tab: each entry that left a memory block, newest first (ADR
/// `memory-makes-room`). A clean-up merges and shortens entries, and the
/// owner sees here what it took out.
fn memory_view(left: &Answer) -> Markup {
    html! {
        section #plan-view.wide {
            @match left {
                Answer::MemoryLeft { entries } => {
                    h2 { "Left the memory" }
                    @if entries.is_empty() {
                        p.note { "No entry left a memory block yet." }
                    }
                    ul.left {
                        @for left in entries {
                            li {
                                p.meta { (when(left.at_ms)) " · block " code { (left.block) } }
                                p.entry { (left.entry) }
                                @match &left.replaced_by {
                                    Some(new) => p.replaced { "Replaced by: " (new) },
                                    None => p.removed { "Removed." },
                                }
                                @if !left.labels.is_empty() {
                                    p.labels { "Labels: " (left.labels.join(", ")) }
                                }
                            }
                        }
                    }
                }
                other => (note(other)),
            }
        }
    }
}

/// The goals that wait for the owner, then the active ones, each in the
/// order of the store.
fn waiting_first(goals: &[crate::protocol::GoalEntry]) -> Vec<&crate::protocol::GoalEntry> {
    let mut sorted: Vec<_> = goals.iter().collect();
    sorted.sort_by_key(|goal| goal.status != "proposed");
    sorted
}

/// The links to `ideas` in the list of the ideas tab. The idea `open` is
/// the current page.
fn idea_list(tab: Tab, ideas: &[crate::protocol::IdeaEntry], open: Option<i64>) -> Markup {
    html! {
        ul {
            @for idea in ideas {
                @let url = tab.url(Some(idea.id));
                li {
                    a id=(link_id(&url)) href=(url) aria-current=[(open == Some(idea.id)).then_some("page")]
                        hx-get=(url) hx-select="#plan-view" hx-target="#plan-view"
                        hx-swap="outerHTML" hx-push-url="true" {
                        span.path { "#" (idea.id) " " (idea.title) }
                        span.size { (idea.notes.len()) " notes" }
                    }
                }
            }
        }
    }
}

/// The goals or the ideas tab: the list, and the item `id`, or the first.
/// `notice` goes on top of the open item.
fn plans_view(tab: Tab, plans: &Answer, id: Option<i64>, notice: Option<Markup>) -> Markup {
    html! {
        div #plan-view.split {
            @match (tab, plans) {
                (Tab::Goals, Answer::Plans { goals, .. }) => {
                    // What waits for the owner comes first.
                    @let goals = waiting_first(goals);
                    @let open = id.and_then(|id| goals.iter().copied().find(|g| g.id == id)).or_else(|| goals.first().copied());
                    nav.files aria-label="Goals" {
                        @if goals.is_empty() {
                            p.note { "No goals yet. littleguy proposes them, and you accept them here." }
                        }
                        ul {
                            @for goal in &goals {
                                @let current = open.is_some_and(|o| o.id == goal.id);
                                @let url = tab.url(Some(goal.id));
                                li {
                                    a id=(link_id(&url)) href=(url) aria-current=[current.then_some("page")]
                                        hx-get=(url) hx-select="#plan-view" hx-target="#plan-view"
                                        hx-swap="outerHTML" hx-push-url="true" {
                                        span.path { "#" (goal.id) " " (goal.title) }
                                        @if goal.status == "proposed" { span.dot title="waiting for you" {} }
                                    }
                                }
                            }
                        }
                    }
                    section #file {
                        @if let Some(notice) = notice { (notice) }
                        @match open {
                            Some(goal) => (goal_doc(goal)),
                            None => p.note { "Nothing to open." },
                        }
                    }
                }
                (Tab::Ideas, Answer::Plans { ideas, answered, .. }) => {
                    // The open ideas come first, then the ones littleguy answered.
                    @let all = ideas.iter().map(|i| (i, false)).chain(answered.iter().map(|i| (i, true)));
                    @let open = id.and_then(|id| all.clone().find(|(i, _)| i.id == id)).or_else(|| all.clone().next());
                    nav.files aria-label="Ideas" {
                        @if ideas.is_empty() && answered.is_empty() {
                            p.note { "No ideas yet. littleguy files them from your chats and its own research." }
                        } @else if ideas.is_empty() {
                            p.note { "No open ideas." }
                        }
                        (idea_list(tab, ideas, open.map(|(o, _)| o.id)))
                        @if !answered.is_empty() {
                            h3 { "Answered" }
                            (idea_list(tab, answered, open.map(|(o, _)| o.id)))
                        }
                    }
                    section #file {
                        @if let Some(notice) = notice { (notice) }
                        @match open {
                            Some((idea, answered)) => (idea_doc(idea, answered)),
                            None => p.note { "Nothing to open." },
                        }
                    }
                }
                (_, other) => section #file.wide { @if let Some(notice) = notice { (notice) } (note(other)) },
            }
        }
    }
}

/// The owner's decision on a goal or an idea. Answers with the open view of
/// its tab, and the tabs, so the waiting count stays right.
#[post("/plans/{decision}/{id}")]
async fn decide_plan(
    State(state): State<AppState>,
    session: Session,
    Path((decision, id)): Path<(String, i64)>,
) -> Response {
    use crate::protocol::PlanDecision;
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let (decision, tab) = match decision.as_str() {
        "accept" => (PlanDecision::Accept, Tab::Goals),
        "decline" => (PlanDecision::Decline, Tab::Goals),
        "drop-goal" => (PlanDecision::DropGoal, Tab::Goals),
        "drop-idea" => (PlanDecision::DropIdea, Tab::Ideas),
        "reopen-idea" => (PlanDecision::ReopenIdea, Tab::Ideas),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let answer = ask(&web, Request::Decide { decision, id }).await;
    let (plans, notice) = if matches!(answer, Answer::Plans { .. }) {
        (answer, None)
    } else {
        (ask(&web, Request::Plans).await, Some(note(&answer)))
    };
    // An accepted goal stays open. A gone item opens the first one.
    let view = plans_view(tab, &plans, Some(id), notice);
    html! { (view) (tabs(&web, tab, true).await) }.into_response()
}

/// One skill, a draft or a file that does not load, as a document.
enum SkillItem<'a> {
    Draft(&'a crate::protocol::SkillDraftEntry),
    Skill(&'a crate::protocol::SkillEntry, SkillEvals<'a>),
    Invalid(&'a crate::protocol::InvalidSkill),
    /// The log of the gate (ADR `a-skill-proves-its-gain`).
    Log(
        &'a crate::protocol::EvalGate,
        &'a [crate::protocol::EvalRunEntry],
    ),
    /// The clusters and the categories over their cap (ADR
    /// `skills-consolidate-before-accept`).
    Consolidation(&'a crate::protocol::SkillConsolidation),
    /// The risky paths through the kept library (ADR
    /// `a-skill-is-vetted-for-its-use`).
    Chains(&'a [crate::protocol::ChainEntry]),
    /// The guide that a task skill is written from (ADR
    /// `a-metaskill-writes-the-skill`).
    Metaskill(&'a crate::protocol::MetaskillEntry),
}

/// What the evals say of an accepted skill: whether it keeps evals, and
/// its newest re-run.
#[derive(Clone, Copy)]
struct SkillEvals<'a> {
    kept: bool,
    last: Option<&'a crate::protocol::EvalRunEntry>,
    /// The gate, whose model the validation names. `None` shows no
    /// validation.
    gate: Option<&'a crate::protocol::EvalGate>,
}

impl<'a> SkillEvals<'a> {
    /// What the evals say of `skill`: whether `kept` names it, its newest
    /// run among `runs`, and the gate.
    fn of(
        skill: &crate::protocol::SkillEntry,
        kept: &[String],
        runs: &'a [crate::protocol::EvalRunEntry],
        gate: Option<&'a crate::protocol::EvalGate>,
    ) -> Self {
        Self {
            kept: kept.contains(&skill.name),
            last: runs
                .iter()
                .find(|run| run.subject == "skill" && run.name == skill.name),
            gate,
        }
    }
}

/// The id that opens the log of the gate. No draft has id 0.
const GATE_LOG_ID: i64 = 0;

/// The id that opens the consolidation. No draft has a negative id.
const CONSOLIDATION_ID: i64 = -1;

/// The id that opens the chains of the kept library.
const CHAINS_ID: i64 = -2;

/// The state of an eval run, in words.
fn eval_state_words(state: &str) -> &'static str {
    match state {
        "queued" => "waits to measure",
        "running" => "measuring",
        "gain" => "gain",
        "no_gain" => "no gain",
        "off" => "not measured: the evals are off",
        "flagged" => "flagged by the vet",
        "superseded" => "superseded",
        _ => "unmeasured",
    }
}

/// A score from 0 to 1000 as a share, such as `0.83`.
fn share(score: Option<u32>) -> String {
    score.map_or_else(
        || String::from("–"),
        |score| format!("{:.2}", f64::from(score) / 1000.0),
    )
}

/// What a trial says about the measured skill, in words. A word that this
/// build does not know makes no claim.
fn load_words(seen: &str) -> Option<&'static str> {
    match seen {
        "not_seen" => Some("no request for the skill seen"),
        "requested" => Some("asked for the skill, no load confirmed"),
        "succeeded" => Some("loaded the skill"),
        _ => None,
    }
}

/// One row of trials as dots, with the mean, the lowest and the highest.
fn trial_row(label: &str, trials: &[crate::protocol::TrialEntry]) -> Markup {
    let scores: Vec<u32> = trials.iter().map(|trial| trial.score).collect();
    let n = u64::try_from(scores.len()).unwrap_or(u64::MAX);
    let mean = (n > 0).then(|| littleguy_core::skill_gate::sum_from(&scores, 0) / n);
    let mean = mean.map(|mean| u32::try_from(mean).unwrap_or(u32::MAX));
    html! {
        div.trial-row {
            span.arm { (label) }
            span.trials {
                @for trial in trials {
                    @let kind = match trial.score { 1000 => "full", 0 => "zero", _ => "part" };
                    span class={"trial " (kind)}
                        title={ "score " (share(Some(trial.score))) ", exit " (trial.status)
                            @if let Some(rounds) = trial.rounds { ", " (rounds) " rounds" }
                            ", " (trial.ms / 1000) " s"
                            @if let Some(words) = trial.skill_load.as_deref().and_then(load_words) { ", " (words) } } {}
                }
            }
            span.spread {
                "mean " (share(mean))
                " · low " (share(scores.iter().min().copied()))
                " · high " (share(scores.iter().max().copied()))
            }
        }
    }
}

/// Which cases show a gain, in words (ADR
/// `skill-cases-come-from-real-work`).
fn evidence_words(evidence: &str) -> Option<&'static str> {
    use littleguy_core::real_gate::Evidence;
    Some(match Evidence::from_label(evidence)? {
        Evidence::Real => "holds on your past messages",
        Evidence::Author => "tested by its author only",
    })
}

/// The evals of one run: the verdict, then each case with its trials.
fn eval_panel(run: &crate::protocol::EvalRunEntry) -> Markup {
    let done: usize = run
        .cases
        .iter()
        .map(|case| case.with.len() + case.without.len())
        .sum();
    let asked =
        usize::try_from(run.trials).unwrap_or(0) * 2 * (run.evals.len() + run.session_evals.len());
    html! {
        section.evals {
            p.meta {
                span class={"tag verdict-" (run.state)} { (eval_state_words(&run.state)) }
                @if run.state == "running" || run.state == "queued" { " · " (done) " of " (asked) " trials" }
                @if run.with_mean.is_some() {
                    " · with " (share(run.with_mean)) " · without " (share(run.without_mean))
                }
                " · margin " (share(Some(run.margin)))
                " · " (run.reason)
                @if let Some(words) = run.evidence.as_deref().and_then(evidence_words) { " · " (words) }
                @if let Some(note) = &run.note { " · " (note) }
            }
            @for (index, case) in run.evals.iter().chain(&run.session_evals).enumerate() {
                div.eval-case {
                    p { strong { "Case " (index + 1) ": " } (case.task) }
                    @if index >= run.evals.len() { p.meta { "From one of your past messages" } }
                    @if let Some(differs) = &case.differs {
                        p.meta { "Checks that the skill does no harm: " (differs) }
                    }
                    p.meta {
                        @for check in &case.checks {
                            @match check {
                                littleguy_core::skill_gate::Check::Contains(text) => span.check { "contains “" (text) "”" },
                                littleguy_core::skill_gate::Check::Absent(text) => span.check { "absent “" (text) "”" },
                            }
                            " "
                        }
                    }
                    @if let Some(trials) = run.cases.get(index) {
                        (trial_row("with", &trials.with))
                        (trial_row("without", &trials.without))
                    }
                }
            }
        }
    }
}

/// A button that sends the owner's skill `action` on `target`, and swaps
/// the open view with the answer.
pub(super) fn skill_button(action: &str, target: &str, label: &str) -> Markup {
    let mut url = format!("/skills/{action}/");
    url.extend(form_urlencoded::byte_serialize(target.as_bytes()));
    html! {
        button hx-post=(url) hx-target="#plan-view" hx-swap="outerHTML" { (label) }
    }
}

/// The document of one skill item.
fn skill_doc(item: &SkillItem<'_>) -> Markup {
    match item {
        SkillItem::Draft(draft) => draft_doc(draft),
        SkillItem::Skill(skill, evals) => html! {
            article.doc {
                header {
                    h2 { (skill.name) }
                    div.actions {
                        @let edit = format!("{}&new=1", skill_url(&skill.name));
                        a.button href=(edit) hx-get=(edit) hx-select="#plan-view"
                            hx-target="#plan-view" hx-swap="outerHTML" hx-push-url="true" { "Edit" }
                        @if evals.kept { (skill_button("rerun", &skill.name, "Run evals again")) }
                        (skill_button("retire", &skill.name, "Retire"))
                    }
                }
                @if let Some(run) = evals.last {
                    @if run.state == "no_gain" {
                        p.error { "No longer gains (" (run.reason) "). The skill stays: retire it if you agree." }
                    }
                    h3 { "Evals" }
                    (eval_panel(run))
                }
                p.meta {
                    span.tag.active { "active" }
                    @if let Some(author) = &skill.author { " · by " (author) }
                    " · " code { (skill.path) }
                }
                @if let Some(gate) = evals.gate {
                    @let (note, holds) = crate::protocol::SkillValidation::note(skill.validated.as_ref(), gate.model.as_deref());
                    @if holds { p.validated { "Validated: " (note) } }
                    @else { p.error.validated { "Validation: " (note) } }
                }
                h3 { "Description" }
                p { (skill.description) }
                @if let Some(vet) = &skill.vet {
                    h3 { "Vet" }
                    (vet_panel(None, vet))
                }
                h3 { "SKILL.md" }
                (markdown(&skill.body))
            }
        },
        SkillItem::Invalid(file) => html! {
            article.doc {
                header { h2 { "Does not load" } }
                p.meta { code { (file.path) } }
                p.error { (file.reason) }
            }
        },
        SkillItem::Log(gate, runs) => eval_log_doc(gate, runs),
        SkillItem::Consolidation(found) => consolidation_doc(found),
        SkillItem::Chains(chains) => chains_doc(chains),
        SkillItem::Metaskill(found) => metaskill::doc(found),
    }
}

/// The document of the chains: each path of kept items that starts at a
/// secret read or a download and ends at a send out or a run. A chain
/// never blocks a kept item. It asks the owner to read the path.
pub(super) fn chains_doc(chains: &[crate::protocol::ChainEntry]) -> Markup {
    html! {
        article.doc {
            header { h2 { "Chains" } }
            p {
                "Each item passed its vet alone, but these paths join them: a secret read or a download "
                "that reaches a send out or a run. Read each path. Retire an item when a path should not exist."
            }
            ol.chains {
                @for chain in chains {
                    li {
                        @for (at, step) in chain.steps.iter().enumerate() {
                            @if at > 0 { " → " }
                            span.tag { (step.subject) } " " strong { (step.name) }
                            " " code { (step.ops.join(", ")) }
                        }
                    }
                }
            }
        }
    }
}

/// The document of the consolidation: each cluster with its links, the
/// categories over their cap, and the skills with no record.
pub(super) fn consolidation_doc(found: &crate::protocol::SkillConsolidation) -> Markup {
    html! {
        article.doc {
            header { h2 { "Consolidation" } }
            p.meta {
                @if found.on { span.tag.active { "on" } } @else { span.tag { "off" } }
                " · link at " (found.cluster_at) " of 1000 · merge at " (found.cluster_min)
                " members · " (found.per_category) " skills per category"
            }
            p {
                "Skills that call the same tools in the same order confuse the choice of a skill. "
                "In a cluster, every two skills overlap at or above the link."
            }
            @if found.clusters.is_empty() { p.note { "No two skills overlap enough to cluster." } }
            @for cluster in &found.clusters {
                section.cluster {
                    h3 {
                        @for (at, member) in cluster.members.iter().enumerate() {
                            @if at > 0 { ", " }
                            (member.name)
                            @if !member.kept { " (draft)" }
                        }
                    }
                    (merge_state(cluster))
                    table.cluster-links {
                        thead { tr { th { "Skill" } th { "Skill" } th { "Overlap" } } }
                        tbody {
                            @for link in &cluster.links {
                                tr { td { (link.a) } td { (link.b) } td { (link.score) } }
                            }
                        }
                    }
                }
            }
            @if !found.asks.is_empty() {
                h3 { "Merges you asked for across agents" }
                @for ask in &found.asks { (merge_ask(ask, found.on)) }
            }
            @if !found.merges.is_empty() {
                h3 { "Merges that wait" }
                @for merge in &found.merges { (merge_matrix(merge)) }
            }
            @if !found.over_cap.is_empty() {
                h3 { "Over the cap" }
                ul {
                    @for count in &found.over_cap {
                        li { (count.category) ": " (count.kept) " kept skills, over " (found.per_category) }
                    }
                }
            }
            @if !found.unrecorded.is_empty() {
                h3 { "No record yet" }
                p.note { "These skills have no record of their steps, so no cluster counts them." }
                ul { @for name in &found.unrecorded { li { (name) } } }
            }
        }
    }
}

/// Where the merge of `cluster` stands, with Keep apart while it is due.
fn merge_state(cluster: &crate::protocol::SkillCluster) -> Markup {
    use crate::protocol::MergeState;
    html! {
        @match cluster.merge {
            MergeState::Short => {}
            MergeState::Due => p {
                span.tag.active { "merge due" }
                " littleguy drafts the merge at its next turn. "
                (skill_button("keep-merge-apart", &cluster.digest, "Keep apart"))
            },
            MergeState::Waiting => p { span.tag { "merge drafted" } " It waits below." },
            MergeState::Declined => p {
                span.tag { "kept apart" }
                " No merge is proposed until one of these skills changes."
            },
        }
    }
}

/// An open ask for a merge across agents. Keep apart closes one that no
/// draft answers. The owner decides any other on its draft. A draft that
/// the gate closed has no page of its own, so its buttons are here.
fn merge_ask(ask: &crate::protocol::OpenMergeAsk, on: bool) -> Markup {
    html! {
        section.merge {
            h4 { (ask.sources.join(", ")) }
            @if let (Some(draft), true) = (ask.draft, ask.failed) {
                p {
                    span.tag { "no gain" } " The merge draft " (draft) " waits for your decision. "
                    (skill_button("accept-anyway", &draft.to_string(), "Accept anyway"))
                    (skill_button("decline", &draft.to_string(), "Decline"))
                }
            } @else if let Some(draft) = ask.draft {
                p {
                    span.tag { "merge drafted" } " "
                    a href=(format!("{}&id={draft}", Tab::Skills.url(None))) { "Read the draft" }
                }
            } @else {
                p {
                    span.tag.active { "merge due" }
                    @if on { " littleguy drafts the merge at a later turn. " }
                    @else { " It waits while the consolidation is off. " }
                    (skill_button("keep-merge-apart", &ask.digest, "Keep apart"))
                }
            }
        }
    }
}

/// The review of a waiting merge: one row per source, its record beside
/// the merged one, and the trials of the merged skill on its cases. A row
/// whose trials fell below its kept mean shows red.
fn merge_matrix(merge: &crate::protocol::PendingMerge) -> Markup {
    let id = merge.draft.to_string();
    let score = |value: Option<u32>| value.map_or_else(|| String::from("-"), |n| n.to_string());
    html! {
        section.merge {
            h4 {
                a href=(format!("{}&id={id}", Tab::Skills.url(None))) { (merge.name) }
                " · evals " (merge.evals)
            }
            table.merge-matrix {
                thead {
                    tr {
                        th { "Source" } th { "Trigger" } th { "Boundary" } th { "Sections" }
                        th { "Kept mean" } th { "Cases" } th { "Merged mean" } th { "Merged low" }
                    }
                }
                tbody {
                    @for row in &merge.rows {
                        tr.regressed[row.regressed] {
                            td { (row.name) } td { (row.trigger) } td { (row.boundary) }
                            td { (row.sections.join(", ")) }
                            td { (score(row.kept_mean)) } td { (row.cases) }
                            td { (score(row.merged_mean)) } td { (score(row.merged_low)) }
                        }
                    }
                    tr.merged {
                        td { (merge.name) } td { (merge.trigger) } td { (merge.boundary) }
                        td colspan="5" { "the merged skill" }
                    }
                }
            }
        }
    }
}

/// The document of the skill draft `draft`, with its evals.
pub(super) fn draft_doc(draft: &crate::protocol::SkillDraftEntry) -> Markup {
    let state = draft
        .evals
        .as_ref()
        .map_or("unmeasured", |run| run.state.as_str());
    let id = draft.id.to_string();
    html! {
        article.doc {
            header {
                h2 { (draft.name) }
                div.actions {
                    @match state {
                        "gain" | "off" => (skill_button("accept", &id, "Accept")),
                        "queued" | "running" | "flagged" => {}
                        _ => (skill_button("accept-anyway", &id, "Accept anyway")),
                    }
                    @if state == "unmeasured" && draft.evals.is_some() {
                        (skill_button("rerun-draft", &id, "Run evals again"))
                    }
                    @if !draft.variant_of.is_empty() && !draft.proposed_name.is_empty() {
                        (skill_button("keep-apart", &id, &format!("Keep as a new skill, {}", draft.proposed_name)))
                    }
                    (skill_button("decline", &id, "Decline"))
                }
            }
            p.meta {
                @match state {
                    "queued" | "running" => span.tag { "measuring" },
                    "flagged" => span.tag.flagged { "flagged by the vet" },
                    _ => span.tag { "waiting for you" },
                }
                " · drafted by littleguy " (when(draft.created_ms))
                @if draft.revises { " · " strong { "replaces the active skill" } }
            }
            @if !draft.variant_of.is_empty() {
                (variant_panel(draft))
            }
            h3 { "Description" }
            p { (draft.description) }
            @if let Ok(record) = serde_json::from_str::<littleguy_core::skill_overlap::Record>(&draft.record) {
                h3 { "What it does" }
                (record_panel(&record))
            }
            h3 { "Before this skill" }
            @if draft.null_hypothesis.is_empty() { p.note { "No null hypothesis." } }
            @else { p { (draft.null_hypothesis) } }
            @if let Some(vet) = &draft.vet {
                h3 { "Vet" }
                (vet_panel(Some(&format!("/skills/accept-flags/{}", draft.id)), vet))
            }
            h3 { "Evals" }
            @match &draft.evals {
                Some(run) => (eval_panel(run)),
                None => p.note { "No evals ran." },
            }
            (draft_reflexes(draft))
            h3 { "SKILL.md" }
            (markdown(&draft.body))
        }
    }
}

/// The reflexes of `draft`, which the owner can try on the past calls.
#[cfg(all(feature = "skills", feature = "reflexes"))]
fn draft_reflexes(draft: &crate::protocol::SkillDraftEntry) -> Markup {
    reflexes::of_draft(draft)
}

/// A build without reflexes shows none.
#[cfg(not(all(feature = "skills", feature = "reflexes")))]
fn draft_reflexes(_draft: &crate::protocol::SkillDraftEntry) -> Markup {
    Markup::default()
}

/// The vet of a skill or a script (ADR `a-skill-is-vetted-for-its-use`):
/// each sensitive operation with the answer of the model. For a flagged
/// draft, `accept` is the URL of the tap that accepts it with each flag
/// named. A kept text has none: the vet never refuses it.
pub(super) fn vet_panel(accept: Option<&str>, vet: &crate::protocol::VetEntry) -> Markup {
    let words = match vet.verdict.as_str() {
        "clear" => "clear: nothing sensitive, or only what its use needs",
        "note" => "note: each operation is justified by its use, and some are medium",
        _ => "flag: an operation is high, unjustified or unanswered",
    };
    html! {
        section.vet {
            p {
                span class={"tag vet-" (vet.verdict)} { (words) }
                @if !vet.model.is_empty() { " · by " (vet.model) }
                " · " (when(vet.at_ms))
            }
            @if let Some(note) = &vet.note { p.note { (note) } }
            @if !vet.ops.is_empty() {
                table.vet-ops {
                    thead { tr { th { "Operation" } th { "Line" } th { "Text" } th { "Severity" } th { "Why the use needs it" } } }
                    tbody {
                        @for op in &vet.ops {
                            tr class={ @if op.flags { "flags" } } {
                                td { (op.kind) @if op.added { " (added by the vet)" } }
                                td { (op.line) }
                                td { code { (op.matched) } }
                                td { (op.severity.as_deref().unwrap_or("no answer")) }
                                td {
                                    @if op.justification.is_empty() { em { "none" } } @else { (op.justification) }
                                    @if !op.specific && !op.justification.is_empty() { " " em { "(fits any use)" } }
                                }
                            }
                        }
                    }
                }
            }
            @if let (true, Some(accept)) = (vet.verdict == "flag", accept) {
                form hx-post=(accept) hx-target="#plan-view" hx-swap="outerHTML" {
                    input type="hidden" name="flags" value=(vet.flags.join(","));
                    label.check {
                        input type="checkbox" name="confirm" required;
                        span { "I read each flag: " (vet.flags.join(", ")) ". Accept the draft all the same." }
                    }
                    div.actions { button type="submit" { "Accept with these flags" } }
                }
            }
        }
    }
}

/// A variant of a kept skill: which skill it revises, and how it differs
/// by section (ADR `skills-consolidate-before-accept`).
fn variant_panel(draft: &crate::protocol::SkillDraftEntry) -> Markup {
    html! {
        section.variant {
            p {
                "This draft does what the skill " strong { (draft.variant_of) } " does, so it waits as a revision of it."
                @if !draft.proposed_name.is_empty() {
                    " The assistant named it " code { (draft.proposed_name) } ". Keep it apart only when it is a different skill."
                }
            }
            @if draft.variant_diff.is_empty() {
                p.note { "The skill it revises is not in the folder now." }
            } @else {
                table.section-diff {
                    thead { tr { th { "Section" } th { "Change" } th { "Now" } th { "Draft" } } }
                    tbody {
                        @for change in &draft.variant_diff {
                            tr class={"change-" (change.change)} {
                                td { @if change.heading.is_empty() { em { "(top)" } } @else { (change.heading) } }
                                td { span.tag { (change.change) } }
                                td { @if change.change != "same" { pre { (change.old) } } }
                                td { @if change.change == "same" { "unchanged" } @else { pre { (change.new) } } }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The record of a skill: when it applies, its steps and their tools, its
/// check and its boundary.
fn record_panel(record: &littleguy_core::skill_overlap::Record) -> Markup {
    html! {
        dl.record {
            dt { "Applies when" } dd { (record.trigger) }
            dt { "Steps" }
            dd {
                ol {
                    @for step in &record.steps {
                        li {
                            (step.verb)
                            @if !step.tools.is_empty() {
                                " · " @for (at, tool) in step.tools.iter().enumerate() {
                                    @if at > 0 { ", " } code { (tool) }
                                }
                            }
                        }
                    }
                }
            }
            dt { "Check" } dd { (record.check) }
            dt { "Not for" } dd { (record.boundary) }
        }
    }
}

/// The log of the eval gate: how it stands and its newest runs.
pub(super) fn eval_log_doc(
    gate: &crate::protocol::EvalGate,
    runs: &[crate::protocol::EvalRunEntry],
) -> Markup {
    html! {
        article.doc {
            header {
                h2 { "Evals" }
                div.actions { (skill_button("rerun", "all", "Run every skill's evals again")) }
            }
            p.meta {
                @if gate.on { span.tag.active { "on" } } @else { span.tag { "off" } }
                " · " (gate.trials) " trials per arm · margin " (share(Some(gate.margin)))
                " · " (gate.trials_today) " of " (gate.daily_trials) " trials today"
            }
            p {
                "The gate found no gain in " strong { (gate.fired) } " of " (gate.finished)
                " measured drafts. A draft must do at least as well with its skill as without it, "
                "with no trial past the margin."
            }
            @if !gate.vet_labels.is_empty() {
                h3 { "Vet" }
                p.note {
                    "Two rates, kept apart: a flag that you accept all the same is a false positive, "
                    "and a passed draft that you decline is a possible miss."
                }
                table.vet-labels {
                    thead { tr { th { "Prompt" } th { "Flags you cleared" } th { "Passed drafts you declined" } } }
                    tbody {
                        @for labels in &gate.vet_labels {
                            tr {
                                td { code { (labels.prompt) } }
                                td { (labels.cleared) " of " (labels.flags) }
                                td { (labels.declined) " of " (labels.passed) }
                            }
                        }
                    }
                }
            }
            @if runs.is_empty() { p.note { "No evals ran yet." } }
            @else {
                table.eval-log {
                    thead { tr { th { "Skill" } th { "Why" } th { "Verdict" } th { "With" } th { "Without" } th {} } }
                    tbody {
                        @for run in runs {
                            tr {
                                td { (run.name) @if run.subject == "skill" { " (skill)" } }
                                td { (run.reason) }
                                td { span class={"tag verdict-" (run.state)} { (eval_state_words(&run.state)) } }
                                td { (share(run.with_mean)) }
                                td { (share(run.without_mean)) }
                                td {
                                    @if let (Some(draft), "no_gain", Some("no_gain")) = (run.draft, run.state.as_str(), run.draft_status.as_deref()) {
                                        (skill_button("accept-anyway", &draft.to_string(), "Accept anyway"))
                                        @if let Some(name) = &run.keeps_apart_as {
                                            " " (skill_button("keep-apart", &draft.to_string(), &format!("Keep as a new skill, {name}")))
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The label of `item` in the list of the skills tab.
fn skill_label(item: &SkillItem<'_>) -> Markup {
    html! {
            @match item {
                SkillItem::Draft(draft) => {
                    span.path { (draft.name) }
                    @match draft.evals.as_ref().map(|run| run.state.as_str()) {
                        Some("queued" | "running") => span.size { "measuring" },
                        _ => span.dot title="waiting for you" {},
                    }
                }
                SkillItem::Skill(skill, evals) => {
                    span.path { (skill.name) }
                    @if evals.last.is_some_and(|run| run.state == "no_gain") {
                        span.size { "no longer gains" }
                    }
                }
                SkillItem::Log(gate, _) => {
                    span.path { "Evals" }
                    span.size { (gate.fired) " no gain" }
                }
                SkillItem::Consolidation(found) => {
                    span.path { "Consolidation" }
                    span.size { (found.clusters.len()) " clusters" }
                }
                SkillItem::Chains(chains) => {
                    span.path { "Chains" }
                    span.size { (chains.len()) " paths" }
                }
                SkillItem::Metaskill(found) => (metaskill::label(found)),
                SkillItem::Invalid(file) => {
                    span.path { (file.path) }
                    span.size { "does not load" }
                }
            }
    }
}

/// The items of the skills tab, in the order of its list.
#[expect(
    clippy::too_many_arguments,
    reason = "each part of the listing is one argument"
)]
fn skill_items<'a>(
    skills: &'a [crate::protocol::SkillEntry],
    invalid: &'a [crate::protocol::InvalidSkill],
    drafts: &'a [crate::protocol::SkillDraftEntry],
    gate: Option<&'a crate::protocol::EvalGate>,
    eval_runs: &'a [crate::protocol::EvalRunEntry],
    kept_evals: &'a [String],
    consolidation: Option<&'a crate::protocol::SkillConsolidation>,
    chains: &'a [crate::protocol::ChainEntry],
    found: Option<&'a crate::protocol::MetaskillEntry>,
) -> Vec<(String, SkillItem<'a>)> {
    drafts
        .iter()
        .map(|draft| {
            (
                format!("{}&id={}", Tab::Skills.url(None), draft.id),
                SkillItem::Draft(draft),
            )
        })
        .chain(skills.iter().map(move |skill| {
            let evals = SkillEvals::of(skill, kept_evals, eval_runs, gate);
            (skill_url(&skill.name), SkillItem::Skill(skill, evals))
        }))
        .chain(
            invalid
                .iter()
                .map(|file| (skill_url(&file.path), SkillItem::Invalid(file))),
        )
        .chain(gate.iter().map(|gate| {
            (
                format!("{}&id={GATE_LOG_ID}", Tab::Skills.url(None)),
                SkillItem::Log(gate, eval_runs),
            )
        }))
        .chain(consolidation.iter().map(|found| {
            (
                format!("{}&id={CONSOLIDATION_ID}", Tab::Skills.url(None)),
                SkillItem::Consolidation(found),
            )
        }))
        .chain((!chains.is_empty()).then(|| {
            (
                format!("{}&id={CHAINS_ID}", Tab::Skills.url(None)),
                SkillItem::Chains(chains),
            )
        }))
        .chain(found.map(|found| {
            (
                format!("{}&id={}", Tab::Skills.url(None), metaskill::METASKILL_ID),
                SkillItem::Metaskill(found),
            )
        }))
        .collect()
}

/// The skills tab: drafts that wait first, then the skills, then the files
/// that do not load. The draft `id` or the skill `name` is open, or the
/// first item. `notice` goes on top of the open item.
fn skills_view(
    skills: &Answer,
    id: Option<i64>,
    name: Option<&str>,
    notice: Option<Markup>,
    form: Option<&SkillForm>,
) -> Markup {
    let Answer::Skills {
        skills,
        invalid,
        drafts,
        gate,
        eval_runs,
        kept_evals,
        consolidation,
        chains,
        metaskill,
        sync_failure,
    } = skills
    else {
        return html! {
            div #plan-view.split {
                section #file.wide { @if let Some(notice) = notice { (notice) } (note(skills)) }
            }
        };
    };
    let items = skill_items(
        skills,
        invalid,
        drafts,
        gate.as_deref(),
        eval_runs,
        kept_evals,
        consolidation.as_deref(),
        chains,
        metaskill.as_deref(),
    );
    let chosen = |item: &SkillItem<'_>| match item {
        SkillItem::Draft(draft) => id == Some(draft.id),
        SkillItem::Log(..) => id == Some(GATE_LOG_ID),
        SkillItem::Consolidation(..) => id == Some(CONSOLIDATION_ID),
        SkillItem::Chains(..) => id == Some(CHAINS_ID),
        SkillItem::Metaskill(..) => id == Some(metaskill::METASKILL_ID),
        SkillItem::Skill(skill, _) => name == Some(skill.name.as_str()),
        // A file that does not load opens by its path. A skill name holds
        // no `/`, so a path never opens a skill.
        SkillItem::Invalid(file) => name == Some(file.path.as_str()),
    };
    let open = items
        .iter()
        .position(|(_, item)| chosen(item))
        .or_else(|| (!items.is_empty()).then_some(0))
        .filter(|_| form.is_none());
    let add = format!("{}&new=1", Tab::Skills.url(None));
    html! {
        div #plan-view.split {
            nav.files aria-label="Skills" {
                @if items.iter().all(|(_, item)| matches!(item, SkillItem::Log(..) | SkillItem::Consolidation(..) | SkillItem::Chains(..) | SkillItem::Metaskill(..))) {
                    p.note { "No skills yet. Add one, put a SKILL.md in the skills folder, or let littleguy draft one." }
                }
                ul {
                    li {
                        a.new id=(link_id(&add)) href=(add) aria-current=[form.map(|_| "page")]
                            hx-get=(add) hx-select="#plan-view" hx-target="#plan-view"
                            hx-swap="outerHTML" hx-push-url="true" {
                            span.path { "+ Add skill" }
                        }
                    }
                    @for (index, (url, item)) in items.iter().enumerate() {
                        @let current = (open == Some(index)).then_some("page");
                        li {
                            a id=(link_id(url)) href=(url) aria-current=[current]
                                hx-get=(url) hx-select="#plan-view" hx-target="#plan-view"
                                hx-swap="outerHTML" hx-push-url="true" {
                                (skill_label(item))
                            }
                        }
                    }
                }
            }
            section #file {
                @if let Some(failure) = sync_failure { p.error { (failure) } }
                @if let Some(notice) = notice { (notice) }
                @match (form, open.and_then(|index| items.get(index))) {
                    (Some(form), _) => (skill_form(form)),
                    (None, Some((_, item))) => (skill_doc(item)),
                    (None, None) => p.note { "Nothing to open." },
                }
            }
        }
    }
}

/// The form of a skill that the owner writes (ADR 0067). The same fields
/// post back, so a refused add keeps what the owner typed.
#[derive(Debug, Default, Deserialize)]
struct SkillForm {
    name: String,
    description: String,
    body: String,
    /// A checked box sends a value. An unchecked box sends nothing.
    replace: Option<String>,
}

impl SkillForm {
    /// An empty form, or the form of the skill `name` when one has it, with
    /// replace checked.
    fn of(skills: &Answer, name: Option<&str>) -> Self {
        let found = match (skills, name) {
            (Answer::Skills { skills, .. }, Some(name)) => {
                skills.iter().find(|skill| skill.name == name)
            }
            _ => None,
        };
        found.map_or_else(Self::default, |skill| Self {
            name: skill.name.clone(),
            description: skill.description.clone(),
            body: skill.body.clone(),
            replace: Some(String::from("on")),
        })
    }

    /// The add request of the form.
    fn request(&self) -> Request {
        Request::AddSkill {
            name: self.name.trim().to_owned(),
            description: self.description.trim().to_owned(),
            body: self.body.clone(),
            replace: self.replace.is_some(),
        }
    }
}

/// The form of a skill, as a document. The engine checks the name, the
/// length of the description and the size of the body, so the form only
/// hints at them.
fn skill_form(form: &SkillForm) -> Markup {
    html! {
        article.doc {
            header { h2 { @if form.replace.is_some() { "Edit skill" } @else { "Add skill" } } }
            p.meta { "littleguy lists it in its prompt and loads it by name when the description fits." }
            form.skill-form hx-post="/skills/add" hx-target="#plan-view" hx-swap="outerHTML" {
                label {
                    span { "Name" }
                    input type="text" name="name" required maxlength="64"
                        pattern="[a-z0-9_\\-]{1,64}" value=(form.name)
                        placeholder="weekly-digest" autocomplete="off";
                }
                label {
                    span { "Description" }
                    input type="text" name="description" required maxlength="200"
                        value=(form.description) placeholder="When to load it, on one line";
                }
                label {
                    span { "SKILL.md body" }
                    textarea name="body" rows="14" placeholder="The steps, in markdown" { (form.body) }
                }
                label.check {
                    input type="checkbox" name="replace" checked[form.replace.is_some()];
                    span { "Replace a skill of this name. Its old file goes to the retired folder." }
                }
                div.actions { button type="submit" { "Save skill" } }
            }
        }
    }
}

/// Writes the skill of the owner's form. Answers with the skills tab, the
/// new skill open, or the form again with the reason it was refused.
#[post("/skills/add")]
async fn add_skill(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<SkillForm>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let name = form.name.trim().to_owned();
    let answer = ask(&web, form.request()).await;
    let view = if matches!(answer, Answer::Skills { .. }) {
        skills_view(&answer, None, Some(&name), None, None)
    } else {
        let skills = ask(&web, Request::Skills).await;
        skills_view(&skills, None, None, Some(note(&answer)), Some(&form))
    };
    html! { (view) (tabs(&web, Tab::Skills, true).await) }.into_response()
}

/// The owner's decision on a skill: accept or decline a draft, or retire a
/// skill. Answers with the skills tab, and the tabs out of band.
#[post("/skills/{action}/{target}")]
async fn decide_skill(
    State(state): State<AppState>,
    session: Session,
    Path((action, target)): Path<(String, String)>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let draft = target.parse::<i64>();
    let request = match (action.as_str(), draft) {
        ("accept", Ok(draft)) => Request::AcceptSkill {
            draft,
            anyway: false,
            clear_flags: Vec::new(),
        },
        ("accept-anyway", Ok(draft)) => Request::AcceptSkill {
            draft,
            anyway: true,
            clear_flags: Vec::new(),
        },
        ("decline", Ok(draft)) => Request::DeclineSkill { draft },
        ("keep-apart", Ok(draft)) => Request::KeepSkillApart { draft },
        ("keep-merge-apart", _) => Request::DeclineSkillMerge {
            digest: target.clone(),
        },
        ("rerun-draft", Ok(draft)) => Request::RerunDraftEvals {
            draft,
            reason: String::from("owner"),
        },
        ("rerun", _) => Request::RerunSkillEvals {
            skill: (target != "all").then(|| target.clone()),
            reason: String::from("owner"),
        },
        ("retire", _) => Request::RetireSkill {
            name: target.clone(),
        },
        (
            metaskill::ACCEPT_EDIT | metaskill::ACCEPT_EDIT_ANYWAY | metaskill::DECLINE_EDIT,
            Ok(id),
        ) => Request::DecideMetaskillEdit {
            id,
            accept: action != metaskill::DECLINE_EDIT,
            anyway: action == metaskill::ACCEPT_EDIT_ANYWAY,
        },
        (metaskill::COMPARE_MODES, _) => Request::CompareSkillModes,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    skill_decided(&web, request).await
}

/// The tap of the owner on a flagged draft (ADR
/// `a-skill-is-vetted-for-its-use`): the flags that the page showed, and
/// the box that says the owner read each one.
#[derive(Debug, Default, Deserialize)]
struct FlagsForm {
    /// The labels of the flags, joined by commas.
    flags: String,
    /// A checked box sends a value. An unchecked box sends nothing.
    confirm: Option<String>,
}

impl FlagsForm {
    /// The flags that the owner clears. An unticked box names no flag, so
    /// the daemon refuses and says why.
    fn cleared(&self) -> Vec<String> {
        if self.confirm.is_none() {
            return Vec::new();
        }
        self.flags
            .split(',')
            .map(str::trim)
            .filter(|flag| !flag.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// Accepts a flagged draft with a tap that names each flag. Answers with
/// the skills tab.
#[post("/skills/accept-flags/{draft}")]
async fn accept_flagged_skill(
    State(state): State<AppState>,
    session: Session,
    Path(draft): Path<i64>,
    Form(form): Form<FlagsForm>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let request = Request::AcceptSkill {
        draft,
        anyway: false,
        clear_flags: form.cleared(),
    };
    skill_decided(&web, request).await
}

/// Sends the owner's decision `request` on a skill, and answers with the
/// skills tab, the tabs out of band, and the reason of a refusal.
async fn skill_decided(web: &Owner, request: Request) -> Response {
    // An accepted draft opens as the skill it became.
    let accepted = match (&request, ask(web, Request::Skills).await) {
        (
            Request::AcceptSkill { draft, .. },
            Answer::Skills {
                drafts, eval_runs, ..
            },
        ) => drafts
            .into_iter()
            .find(|entry| entry.id == *draft)
            .map(|entry| entry.name)
            .or_else(|| {
                eval_runs
                    .into_iter()
                    .find(|run| run.draft == Some(*draft))
                    .map(|run| run.name)
            }),
        (
            Request::RerunSkillEvals {
                skill: Some(name), ..
            },
            _,
        ) => Some(name.clone()),
        _ => None,
    };
    // A decided edit of the metaskill, or a comparison of the modes, keeps
    // the metaskill open.
    let open = matches!(
        request,
        Request::DecideMetaskillEdit { .. } | Request::CompareSkillModes
    )
    .then_some(metaskill::METASKILL_ID);
    let answer = ask(web, request).await;
    let (skills, notice) = if matches!(answer, Answer::Skills { .. }) {
        (answer, None)
    } else {
        (ask(web, Request::Skills).await, Some(note(&answer)))
    };
    let view = skills_view(&skills, open, accepted.as_deref(), notice, None);
    html! { (view) (tabs(web, Tab::Skills, true).await) }.into_response()
}

/// The document of one patch: its title, status, warnings, body and diff,
/// and Open and Decline while it waits. The Open button carries the digest
/// of the diff on the page, so the daemon opens exactly what the owner read.
fn patch_doc(patch: &PatchEntry) -> Markup {
    let waiting = patch.status == "waiting";
    let open_url = format!("/patches/open/{}/{}", patch.id, patch.digest);
    let decline_url = format!("/patches/decline/{}/{}", patch.id, patch.digest);
    html! {
        article.doc {
            header {
                h2 { (patch.title) }
                @if waiting {
                    div.actions {
                        button hx-post=(open_url) hx-target="#plan-view" hx-swap="outerHTML" {
                            "Open draft PR"
                        }
                        button hx-post=(decline_url) hx-target="#plan-view" hx-swap="outerHTML" {
                            "Decline"
                        }
                    }
                }
            }
            p.meta {
                @if waiting { span.tag { "waiting for you" } } @else { span.tag.active { (patch.status) } }
                " · proposed by littleguy " (when(patch.created_ms))
                " · base " code { (patch.base.chars().take(12).collect::<String>()) }
                @if let Some(revised) = patch.revises { " · revises patch " (revised) }
                @if let Some(url) = &patch.pr_url { " · " a href=(url) { "PR #" (patch.pr.unwrap_or_default()) } }
            }
            @if let Some(reason) = &patch.reason { p.note { "Declined: " (reason) } }
            @for warning in &patch.warnings { p.error { "Read with care: " (warning) "." } }
            h3 { "Description" }
            (markdown(&patch.body))
            h3 { "Diff" }
            pre.diff { code { (patch.diff) } }
        }
    }
}

/// The patches tab: the patches, and the one that is open, or the first.
fn patches_view(patches: &Answer, id: Option<i64>, notice: Option<Markup>) -> Markup {
    let Answer::Patches { repo, patches } = patches else {
        return html! {
            div #plan-view.split {
                section #file.wide { @if let Some(notice) = notice { (notice) } (note(patches)) }
            }
        };
    };
    let open = patches
        .iter()
        .position(|patch| Some(patch.id) == id)
        .or_else(|| (!patches.is_empty()).then_some(0));
    html! {
        div #plan-view.split {
            nav.files aria-label="Patches" {
                @if patches.is_empty() {
                    p.note { "No patches for " (repo) " yet. littleguy proposes one with propose_patch." }
                }
                ul {
                    @for (index, patch) in patches.iter().enumerate() {
                        @let url = Tab::Patches.url(Some(patch.id));
                        @let current = (open == Some(index)).then_some("page");
                        li {
                            a id=(link_id(&url)) href=(url) aria-current=[current]
                                hx-get=(url) hx-select="#plan-view" hx-target="#plan-view"
                                hx-swap="outerHTML" hx-push-url="true" {
                                span.path { (patch.title) }
                                @if patch.status == "waiting" {
                                    span.dot title="waiting for you" {}
                                } @else {
                                    span.size { (patch.status) }
                                }
                            }
                        }
                    }
                }
            }
            section #file {
                @if let Some(notice) = notice { (notice) }
                @match open.and_then(|index| patches.get(index)) {
                    Some(patch) => (patch_doc(patch)),
                    None => p.note { "Nothing to open." },
                }
            }
        }
    }
}

/// The owner opens or declines a patch. The digest in the path is the one
/// on the page that the owner read. Answers with the patches tab, and the
/// tabs out of band.
#[post("/patches/{action}/{id}/{digest}")]
async fn decide_patch(
    State(state): State<AppState>,
    session: Session,
    Path((action, id, digest)): Path<(String, i64, String)>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let request = match action.as_str() {
        "open" => Request::OpenPatch { id, digest },
        "decline" => Request::DeclinePatch { id, reason: None },
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let answer = ask(&web, request).await;
    let notice = match &answer {
        Answer::PatchOpened { pr, url, .. } => Some(html! {
            p.note { "Opened draft PR " a href=(url) { "#" (pr) } "." }
        }),
        Answer::Patches { .. } => None,
        _ => Some(note(&answer)),
    };
    let view = patches_view(&ask(&web, Request::Patches).await, Some(id), notice);
    html! { (view) (tabs(&web, Tab::Patches, true).await) }.into_response()
}

/// The owner accepts a script draft. The digest in the path is the one on
/// the page that the owner read. Answers with the scripts tab, and the
/// tabs out of band.
#[post("/scripts/accept/{id}/{digest}")]
async fn accept_script(
    State(state): State<AppState>,
    session: Session,
    Path((id, digest)): Path<(i64, String)>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let request = Request::AcceptScript {
        id,
        digest,
        clear_flags: Vec::new(),
    };
    let answer = ask(&web, request).await;
    script_answer(&web, &answer, Some(id), None).await
}

/// Accepts a flagged script draft with a tap that names each flag (ADR
/// `a-skill-is-vetted-for-its-use`). Answers as an accept does.
#[post("/scripts/accept-flags/{id}/{digest}")]
async fn accept_flagged_script(
    State(state): State<AppState>,
    session: Session,
    Path((id, digest)): Path<(i64, String)>,
    Form(form): Form<FlagsForm>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let request = Request::AcceptScript {
        id,
        digest,
        clear_flags: form.cleared(),
    };
    let answer = ask(&web, request).await;
    script_answer(&web, &answer, Some(id), None).await
}

/// The owner declines a script draft, or retires a script. Answers with
/// the scripts tab, and the tabs out of band.
#[post("/scripts/{action}/{target}")]
async fn decide_script(
    State(state): State<AppState>,
    session: Session,
    Path((action, target)): Path<(String, String)>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let request = match (action.as_str(), target.parse::<i64>()) {
        ("decline", Ok(id)) => Request::DeclineScript { id },
        ("retire", _) => Request::RetireScript {
            name: target.clone(),
            sha256: None,
        },
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let answer = ask(&web, request).await;
    script_answer(&web, &answer, None, Some(&target)).await
}

/// The scripts tab after a decision: a refusal goes on top, and the tabs
/// swap out of band, so the waiting count stays right.
async fn script_answer(
    web: &Owner,
    answer: &Answer,
    id: Option<i64>,
    name: Option<&str>,
) -> Response {
    let notice = match answer {
        Answer::Scripts { .. } => None,
        _ => Some(note(answer)),
    };
    let view = scripts::view(&ask(web, Request::Scripts).await, id, name, notice);
    html! { (view) (tabs(web, Tab::Scripts, true).await) }.into_response()
}

/// Whether `path` names a Markdown file, in any case.
pub(super) fn is_markdown(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}

/// The pane of the open file. Markdown renders. Other text shows as it is.
fn open_file(file: Option<&Answer>) -> Markup {
    html! {
        section #file {
            @match file {
                None => p.note { "Pick a file." },
                Some(Answer::WorkspaceFile { path, bytes, text }) => {
                    h2 { (path) }
                    @match text {
                        Some(text) if is_markdown(path) => {
                            (Markstream::new(text.as_str()).mode(Mode::Docs).class("markstream doc"))
                        }
                        Some(text) => pre { (text) },
                        None => p.note { (bytes) " bytes. The file is not text, or it is too large to show." },
                    }
                }
                Some(other) => (note(other)),
            }
        }
    }
}

/// The form of a sign-in link.
#[derive(Debug, Deserialize)]
struct Token {
    token: String,
}

/// Redeems a sign-in link, then sends the browser to the home page.
#[get("/login")]
async fn login(
    State(state): State<AppState>,
    session: Session,
    Query(form): Query<Token>,
) -> Response {
    let Some(web) = web(&state) else {
        return broken();
    };
    // The token is a link of the owner, or nothing.
    let owner = &web.owner;
    if !owner.logins.redeem(&form.token) {
        let body = page(
            "Sign in",
            None,
            &html! { h1 { "littleguy" } p { "This link was used or is too old. " (SIGN_IN) } },
        );
        return (StatusCode::FORBIDDEN, body).into_response();
    }
    // A new id, so a session id that was set before sign-in is worth nothing.
    session.rotate_id().await;
    session.insert(OWNER_KEY, owner.name.as_str()).await;
    Redirect::to("/").into_response()
}

/// Ends the owner session.
#[post("/logout")]
async fn logout(session: Session) -> Response {
    session.destroy().await;
    Redirect::to("/").into_response()
}

/// The form of a chat message.
#[derive(Debug, Deserialize)]
struct Message {
    text: String,
}

/// Sends one message to the assistant, and shows its answer as the model
/// writes it. The answer streams from [`chat_stream`].
/// Starts a new conversation. The answer replaces the thread.
#[post("/new")]
async fn new_conversation(State(state): State<AppState>, session: Session) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match ask(&web, Request::NewConversation).await {
        // The poller of the page names turns that are gone, so it starts
        // over with the empty thread. News that the owner did not see
        // waits, and shows at once.
        Answer::Cleared => {
            let (earlier, kept) = match ask(&web, Request::Thread).await {
                Answer::Thread { earlier, kept, .. } => (earlier, kept),
                _ => (Vec::new(), 0),
            };
            html! {
                @if earlier.is_empty() {
                    p.empty { "Say hi to littleguy." }
                }
                @for row in &earlier { (earlier_turn(&row.text)) }
                (unread::poller(&crate::protocol::SeenMark::default(), kept, 0, true))
            }
            .into_response()
        }
        other => note(&other).into_response(),
    }
}

#[post("/chat")]
async fn chat(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<Message>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let id = web.streams.put(web.handle.chat_live(form.text));
    answer_stream(&format!("/chat/stream/{id}")).into_response()
}

/// Streams one answer that [`chat`] started, once.
#[get("/chat/stream/{id}")]
async fn chat_stream(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    Sse::new(answer::answer_events(web.streams.take(&id)))
        .keep_alive(autumn_web::sse::keep_alive())
        .into_response()
}

/// Where a card of the chat stands, and who asks on it.
#[derive(Debug, Default, Clone, Copy, Deserialize)]
struct Place {
    /// The side thread whose page shows the card. The main chat has none.
    page: Option<SubthreadId>,
    /// The side thread that asks. The main chat has none.
    asks: Option<SubthreadId>,
}

impl Place {
    /// The query that carries this place, or nothing for the main chat.
    fn query(self) -> String {
        let parts: Vec<String> = [("page", self.page), ("asks", self.asks)]
            .into_iter()
            .filter_map(|(name, id)| Some(format!("{name}={}", id?.get())))
            .collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!("?{}", parts.join("&"))
        }
    }

    /// The side thread that asks, on a page that is not its own.
    fn elsewhere(self) -> Option<SubthreadId> {
        self.asks.filter(|asks| self.page != Some(*asks))
    }
}

/// A link to the side thread `id`, called `name`.
fn thread_link(id: SubthreadId, name: &str) -> Markup {
    html! { a href=(format!("/threads/{}", id.get())) { (name) } }
}

/// The calls that wait, as cards under the thread of the chat. The chat
/// script asks for them again after each answer. The page of a side thread
/// `page` shows its own calls. The main chat shows each one.
async fn pending(web: &Owner, page: Option<SubthreadId>) -> Markup {
    pending_with(web, page, None).await
}

/// The calls that wait, under `notice`.
async fn pending_with(web: &Owner, page: Option<SubthreadId>, notice: Option<Markup>) -> Markup {
    let answer = ask(web, Request::Approvals).await;
    let place = Place { page, asks: None };
    let shows = |entry: &&ApprovalEntry| {
        page.is_none() || entry.subthread.as_ref().map(|thread| thread.id) == page
    };
    html! {
        div #pending aria-live="polite" data-src={ "/chat/pending" (place.query()) } {
            @if let Some(notice) = notice { (notice) }
            @match &answer {
                Answer::Approvals { entries } => @for entry in entries.iter().filter(shows) {
                    (card(entry, page))
                },
                // A daemon with no approvals has nothing to show here.
                Answer::Off { .. } => {},
                other => (note(other)),
            }
        }
    }
}

/// The labels of the two buttons of `entry`. A connect request takes the
/// labels of its chat notice.
const fn choices(entry: &ApprovalEntry) -> (&'static str, &'static str) {
    if entry.connect.is_some() {
        ("Connected", "Skip")
    } else {
        ("Approve", "Deny")
    }
}

/// One call that waits, with its buttons, in the chat of `page`.
fn card(entry: &ApprovalEntry, page: Option<SubthreadId>) -> Markup {
    let base = format!("/chat/approvals/{}", entry.id);
    let place = Place {
        page,
        asks: entry.subthread.as_ref().map(|thread| thread.id),
    };
    let query = place.query();
    let other = entry
        .subthread
        .as_ref()
        .filter(|_| place.elsewhere().is_some());
    let (yes, no) = choices(entry);
    let verb = if entry.connect.is_some() {
        "needs an account for"
    } else {
        "asks to use"
    };
    html! {
        div.msg.lg.approval {
            div.body {
                p {
                    @if let Some(thread) = other {
                        "The thread " (thread_link(thread.id, &thread.name)) " "
                    } @else { "littleguy " }
                    (verb) " " strong { (entry.tool) } " (request #" (entry.id) ")"
                }
                pre { (entry.text) }
                (extras(entry, "/chat/approvals", "#pending", &query))
                div.actions {
                    button.approve hx-post={ (base) "/approve" (query) } hx-target="closest .approval"
                        hx-swap="outerHTML" { (yes) }
                    button hx-post={ (base) "/deny" (query) } hx-target="closest .approval"
                        hx-swap="outerHTML" { (no) }
                }
            }
        }
    }
}

/// What the owner can do on `entry` beside the decision (ADR
/// `the-owner-undoes-a-step`): answer about an unknown outcome, and undo
/// an earlier step. Each button posts under `base`, with `query` at the end,
/// and renders `target` again, so the request keeps its decision buttons.
fn extras(entry: &ApprovalEntry, base: &str, target: &str, query: &str) -> Markup {
    let press = |kind: &str, value: &str, label: &str| {
        html! {
            button.extra hx-post={ (base) "/" (entry.id) "/" (kind) "/" (value) (query) }
                hx-target=(target) hx-swap="outerHTML" { (label) }
        }
    };
    html! {
        @if !entry.happened.is_empty() {
            div.happened {
                p { "An earlier call of this tool ended with an unknown outcome. Say what \
                     happened, then decide this request." }
                @for happened in &entry.happened {
                    (press("happened", happened.word(), happened.label()))
                }
            }
        }
        @if let Some(asked) = &entry.undo_asked {
            p.note { (crate::approvals::undo_on_its_way(asked)) }
        }
        @if !entry.undo.is_empty() {
            div.undo {
                p { "Undo back to a step. It also undoes each step above it." }
                ul {
                    @for step in &entry.undo {
                        li {
                            strong { (step.tool) } " " span.muted { (step.text) } " "
                            (press("undo", &step.call, "Undo back to here"))
                        }
                    }
                }
            }
        }
        @if entry.approval_ends_undo {
            p.note {
                "Nobody can take the call of this request back. "
                (crate::approvals::approval_ends(entry.undo_asked.is_some()))
            }
        }
    }
}

/// The request of an extra button on request `id`.
fn extra_request(id: i64, kind: &str, value: &str) -> Option<Request> {
    match kind {
        "undo" => Some(Request::Undo {
            id: Some(id),
            call: value.to_owned(),
        }),
        "happened" => Some(Request::Reconcile {
            id,
            happened: crate::protocol::Happened::from_word(value)?,
        }),
        _ => None,
    }
}

/// Sends an undo or an answer about an unknown outcome from a card in the
/// chat. The request still waits, so the cards show again.
#[post("/chat/approvals/{id}/{kind}/{value}")]
async fn chat_extra(
    State(state): State<AppState>,
    session: Session,
    Path((id, kind, value)): Path<(i64, String, String)>,
    Query(place): Query<Place>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let Some(request) = extra_request(id, &kind, &value) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let done = note(&ask(&web, request).await);
    pending_with(&web, place.page, Some(done))
        .await
        .into_response()
}

/// The calls that wait, for the chat.
#[get("/chat/pending")]
async fn chat_pending(
    State(state): State<AppState>,
    session: Session,
    Query(place): Query<Place>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    pending(&web, place.page).await.into_response()
}

/// Approves or denies call `id` from its card in the chat. The card then
/// asks for the answer of the run until it comes.
#[post("/chat/approvals/{id}/{choice}")]
async fn chat_decide(
    State(state): State<AppState>,
    session: Session,
    Path((id, choice)): Path<(i64, String)>,
    Query(place): Query<Place>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let (request, done) = match choice.as_str() {
        "approve" => (Request::Approve { id }, "Approved"),
        "deny" => (Request::Deny { id, reason: None }, "Denied"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let asked = web.clone();
    web.decisions
        .start(id, async move { ask(&asked, request).await });
    let result = format!("/chat/approvals/{id}/result{}", place.query());
    html! {
        div.msg.lg.approval.decided hx-get=(result) hx-trigger=(RESULT_EVERY)
            hx-target="#pending" hx-swap="outerHTML" {
            div.body {
                p { (done) " request #" (id) ". littleguy goes on." }
                span.dot {} span.dot {} span.dot {}
            }
        }
    }
    .into_response()
}

/// The answer of the run after a decision in the chat. It joins the thread,
/// and the cards show again: the run may wait on its next call. The answer
/// of a side thread stays in that thread, so the main chat links to it. While
/// the run goes on, it answers with no content, and the card asks again.
#[get("/chat/approvals/{id}/result")]
async fn chat_decided(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = match web.decisions.take(id) {
        Poll::Running => return StatusCode::NO_CONTENT.into_response(),
        Poll::Done(answer) => Some(answer),
        Poll::Unknown => None,
    };
    let turn = answer.as_ref().and_then(|answer| match answer {
        // A call that waits again shows as its card, not as text.
        Answer::Waiting { .. } => None,
        other => {
            let (text, ok) = answer::chat_text(other);
            Some(place.elsewhere().filter(|_| ok).map_or_else(
                || answer_turn(&text, ok),
                |thread| {
                    html! {
                        p.note {
                            "The thread went on. "
                            (thread_link(thread, "Read its answer"))
                        }
                    }
                },
            ))
        }
    });
    html! {
        @if let Some(turn) = turn {
            div hx-swap-oob="beforeend:#thread" { (turn) }
        }
        (pending(&web, place.page).await)
    }
    .into_response()
}

/// The approvals section, with `notice` on top.
async fn approvals_section(web: &Owner, notice: Option<Markup>) -> Markup {
    let answer = ask(web, Request::Approvals).await;
    html! {
        section #approvals {
            h2 { "Approvals" }
            @if let Some(notice) = notice { (notice) }
            @match &answer {
                Answer::Approvals { entries } if entries.is_empty() => p.note { "No call waits for an approval or a connect." },
                Answer::Approvals { entries } => ul { @for entry in entries { (approval(entry)) } },
                other => (note(other)),
            }
        }
    }
}

/// One call that waits, with its buttons.
fn approval(entry: &ApprovalEntry) -> Markup {
    let (yes, no) = choices(entry);
    html! {
        li {
            strong { "#" (entry.id) " " (entry.tool) }
            @if let Some(thread) = &entry.subthread {
                " in the thread " (thread_link(thread.id, &thread.name))
            }
            pre { (entry.text) }
            (extras(entry, "/approvals", "#approvals", ""))
            button hx-post={ "/approvals/" (entry.id) "/approve" } hx-target="#approvals" hx-swap="outerHTML" { (yes) }
            button hx-post={ "/approvals/" (entry.id) "/deny" } hx-target="#approvals" hx-swap="outerHTML" { (no) }
        }
    }
}

/// The approvals section.
#[get("/approvals")]
async fn approvals(State(state): State<AppState>, session: Session) -> Response {
    show(&state, &session, Section::Approvals).await
}

/// Approves call `id`. The page does not wait for the run.
#[post("/approvals/{id}/approve")]
async fn approve(State(state): State<AppState>, session: Session, Path(id): Path<i64>) -> Response {
    decide(&state, &session, id, Request::Approve { id }, "Approved").await
}

/// Denies call `id`. The page does not wait for the run.
#[post("/approvals/{id}/deny")]
async fn deny(State(state): State<AppState>, session: Session, Path(id): Path<i64>) -> Response {
    let request = Request::Deny { id, reason: None };
    decide(&state, &session, id, request, "Denied").await
}

/// Sends an undo or an answer about an unknown outcome from the approvals
/// section. The request still waits, so the section shows again.
#[post("/approvals/{id}/{kind}/{value}")]
async fn extra(
    State(state): State<AppState>,
    session: Session,
    Path((id, kind, value)): Path<(i64, String, String)>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let Some(request) = extra_request(id, &kind, &value) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let done = note(&ask(&web, request).await);
    render_section(&web, Section::Approvals, Some(done))
        .await
        .into_response()
}

/// How often a decided call asks for its result.
const RESULT_EVERY: &str = "every 1s";

/// Starts the decision `request` on call `id` and answers at once. The
/// decision drives the run on, which takes a model turn, so it goes on
/// while the section asks for its result.
async fn decide(
    state: &AppState,
    session: &Session,
    id: i64,
    request: Request,
    done: &str,
) -> Response {
    let web = match signed(state, session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let asked = web.clone();
    web.decisions
        .start(id, async move { ask(&asked, request).await });
    let result = format!("/approvals/{id}/result");
    html! {
        section #approvals hx-get=(result) hx-trigger=(RESULT_EVERY) hx-swap="outerHTML" {
            h2 { "Approvals" }
            p.note { (done) " request #" (id) ". It runs now, and its answer shows here." }
        }
    }
    .into_response()
}

/// The result of the decision on call `id`. While the run goes on, it
/// answers with no content, so the section keeps its notice and asks again.
#[get("/approvals/{id}/result")]
async fn decided(State(state): State<AppState>, session: Session, Path(id): Path<i64>) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match web.decisions.take(id) {
        Poll::Running => StatusCode::NO_CONTENT.into_response(),
        Poll::Done(answer) => render_section(&web, Section::Approvals, Some(note(&answer)))
            .await
            .into_response(),
        Poll::Unknown => render_section(&web, Section::Approvals, None)
            .await
            .into_response(),
    }
}

/// The pairing section, with `notice` on top.
async fn pairs_section(web: &Owner, notice: Option<Markup>) -> Markup {
    let answer = ask(web, Request::Pairs).await;
    html! {
        section #pairs {
            h2 { "Who can talk to it" }
            @if let Some(notice) = notice { (notice) }
            @match &answer {
                Answer::Pairs { entries } if entries.is_empty() => p.note { "No allowed senders." },
                Answer::Pairs { entries } => ul { @for entry in entries { (pair_line(entry)) } },
                other => (note(other)),
            }
            form hx-post="/pairs/pair" hx-target="#pairs" hx-swap="outerHTML" {
                input name="code" placeholder="ABCD-1234" required aria-label="Pairing code";
                button type="submit" { "Pair" }
            }
        }
    }
}

/// One allowed sender. A paired sender has an unpair button.
fn pair_line(entry: &PairEntry) -> Markup {
    let vals = serde_json::json!({ "sender": entry.sender }).to_string();
    html! {
        li {
            (entry.channel) " " code { (entry.sender) } " (" (entry.source) ")"
            @if entry.source == "paired" {
                button hx-post="/pairs/unpair" hx-vals=(vals) hx-target="#pairs" hx-swap="outerHTML" { "Unpair" }
            }
        }
    }
}

/// The pairing section.
#[get("/pairs")]
async fn pairs(State(state): State<AppState>, session: Session) -> Response {
    show(&state, &session, Section::Pairs).await
}

/// The form of a pairing code.
#[derive(Debug, Deserialize)]
struct Code {
    code: String,
}

/// Redeems a pairing code.
#[post("/pairs/pair")]
async fn pair(State(state): State<AppState>, session: Session, Form(form): Form<Code>) -> Response {
    let request = Request::Pair { code: form.code };
    act(&state, &session, request, Section::Pairs).await
}

/// The form of an unpair button.
#[derive(Debug, Deserialize)]
struct Sender {
    sender: String,
}

/// Takes a paired sender off its channel.
#[post("/pairs/unpair")]
async fn unpair(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<Sender>,
) -> Response {
    let request = Request::Unpair {
        sender: form.sender,
    };
    act(&state, &session, request, Section::Pairs).await
}

/// The refine section, with `notice` on top.
async fn overlays_section(web: &Owner, notice: Option<Markup>) -> Markup {
    let answer = ask(web, Request::Overlays).await;
    html! {
        section #refine {
            h2 { "Refine" }
            @if let Some(notice) = notice { (notice) }
            @match &answer {
                Answer::Overlays { active, entries, .. } => {
                    @if entries.is_empty() { p.note { "No overlay versions yet." } }
                    @else { ul { @for entry in entries { (overlay_line(entry)) } } }
                    @if active.is_none() { p.note { "No version is active: the assistant runs on its config." } }
                    button hx-post="/refine/propose" hx-target="#refine" hx-swap="outerHTML" hx-disabled-elt="this" { "Propose" }
                    @if active.is_some() {
                        button hx-post="/refine/rollback" hx-target="#refine" hx-swap="outerHTML" { "Roll back" }
                    }
                }
                other => (note(other)),
            }
        }
    }
}

/// One overlay version, with its activate button.
fn overlay_line(entry: &OverlayEntry) -> Markup {
    let parts = if entry.parts.is_empty() {
        String::from("no change")
    } else {
        entry.parts.join(", ")
    };
    html! {
        li {
            a href={ "/refine/" (entry.version) } { "v" (entry.version) }
            " " (entry.author) " " (entry.created_at) " (" (parts) ")"
            @if entry.active { " " strong { "active" } }
            @else {
                button hx-post={ "/refine/" (entry.version) "/activate" } hx-target="#refine" hx-swap="outerHTML" { "Activate" }
            }
        }
    }
}

/// The refine section.
#[get("/refine")]
async fn overlays(State(state): State<AppState>, session: Session) -> Response {
    show(&state, &session, Section::Refine).await
}

/// One overlay version as JSON.
#[get("/refine/{version}")]
async fn overlay(
    State(state): State<AppState>,
    session: Session,
    Path(version): Path<u64>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::OverlayShow { version }).await;
    let body = match &answer {
        Answer::Overlay { entry, overlay } => html! {
            h1 { "Overlay v" (entry.version) }
            p { (entry.author) " " (entry.created_at) @if entry.active { " (active)" } }
            pre { (overlay) }
            a href="/" { "Back" }
        },
        other => html! { h1 { "Overlay v" (version) } (note(other)) a href="/" { "Back" } },
    };
    page("Overlay", None, &body).into_response()
}

/// Asks the proposer for an overlay.
#[post("/refine/propose")]
async fn propose(State(state): State<AppState>, session: Session) -> Response {
    act(&state, &session, Request::RefinePropose, Section::Refine).await
}

/// Activates overlay `version`.
#[post("/refine/{version}/activate")]
async fn activate(
    State(state): State<AppState>,
    session: Session,
    Path(version): Path<u64>,
) -> Response {
    let request = Request::OverlayActivate {
        version,
        expected: None,
    };
    act(&state, &session, request, Section::Refine).await
}

/// Activates the version before.
#[post("/refine/rollback")]
async fn rollback(State(state): State<AppState>, session: Session) -> Response {
    act(&state, &session, Request::OverlayRollback, Section::Refine).await
}

/// The OAuth connections, when the build has them.
async fn connections_section(web: &Owner) -> Markup {
    let answer = ask(web, Request::Connections).await;
    html! {
        section #connections {
            h2 { "Connections" }
            @match &answer {
                Answer::Connections { entries } if entries.is_empty() => p.note { "No connections. Run `lg connect <integration>`." },
                Answer::Connections { entries } => ul { @for entry in entries { (connection_line(entry)) } },
                other => (note(other)),
            }
        }
    }
}

/// One OAuth connection.
fn connection_line(entry: &ConnectionEntry) -> Markup {
    html! {
        li {
            (entry.integration) " " code { (entry.connection) } " " (entry.provider) " " (entry.created_at)
            @if entry.refresh_exhausted { " " strong { "connect again" } }
        }
    }
}

/// The section that an action changes.
#[derive(Debug, Clone, Copy)]
enum Section {
    Approvals,
    Pairs,
    Refine,
}

/// The markup of `section` for `web`, with `notice` on top.
async fn render_section(web: &Owner, section: Section, notice: Option<Markup>) -> Markup {
    match section {
        Section::Approvals => approvals_section(web, notice).await,
        Section::Pairs => pairs_section(web, notice).await,
        Section::Refine => overlays_section(web, notice).await,
    }
}

/// Renders one section for the owner.
async fn show(state: &AppState, session: &Session, section: Section) -> Response {
    let web = match signed(state, session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    render_section(&web, section, None).await.into_response()
}

/// Sends `request`, then renders `section` again with the answer on top.
async fn act(state: &AppState, session: &Session, request: Request, section: Section) -> Response {
    let web = match signed(state, session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, request).await;
    render_section(&web, section, Some(note(&answer)))
        .await
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::PastCall;

    /// ADR `a-trial-says-whether-it-loaded-the-skill`: the title of a dot
    /// says what the trial did with the skill. An old trial and an unknown
    /// word say nothing about it.
    #[test]
    fn a_trial_dot_says_whether_it_loaded_the_skill() {
        let row = |seen: Option<&str>| {
            let wire = seen.map_or_else(
                || String::from(r#"{"score":500,"status":0,"ms":3000}"#),
                |seen| format!(r#"{{"score":500,"status":0,"ms":3000,"skill_load":"{seen}"}}"#),
            );
            let trial: crate::protocol::TrialEntry = serde_json::from_str(&wire).unwrap();
            trial_row("with", &[trial]).into_string()
        };
        assert!(row(Some("succeeded")).contains("3 s, loaded the skill\""));
        assert!(row(Some("requested")).contains("3 s, asked for the skill, no load confirmed\""));
        assert!(row(Some("not_seen")).contains("3 s, no request for the skill seen\""));
        assert!(row(None).contains("3 s\""));
        assert!(row(Some("later")).contains("3 s\""));
    }

    /// ADR `the-owner-undoes-a-step`: a card shows a button for each step
    /// and each answer, and escapes the words of a tool call.
    #[test]
    fn a_card_shows_its_undo_steps_and_its_answers() {
        use crate::protocol::{Happened, UndoStep};
        let mut entry = ApprovalEntry {
            subthread: None,
            id: 7,
            tool: String::from("send"),
            text: String::from("send it"),
            undo: Vec::new(),
            undo_asked: None,
            approval_ends_undo: false,
            happened: Vec::new(),
            connect: None,
        };
        let plain = extras(&entry, "/approvals", "#approvals", "").into_string();
        assert_eq!(plain, "", "shadow and off show nothing");
        entry.undo.push(UndoStep {
            call: String::from("6:0"),
            tool: String::from("note"),
            text: String::from("<b>drinks</b>"),
        });
        entry.happened.push(Happened::NotRun);
        let card = extras(&entry, "/approvals", "#approvals", "").into_string();
        assert!(card.contains("hx-post=\"/approvals/7/undo/6:0\""), "{card}");
        assert!(
            card.contains("hx-post=\"/approvals/7/happened/not-run\""),
            "{card}"
        );
        assert!(card.contains("&lt;b&gt;drinks"), "{card}");
        assert!(!card.contains("deny this request"), "{card}");
        entry.approval_ends_undo = true;
        let ends = extras(&entry, "/approvals", "#approvals", "").into_string();
        assert!(ends.contains("deny this request"), "{ends}");
        // Issue #659: an undo that is on its way stays on the card.
        entry.undo_asked = entry.undo.pop();
        let asked = extras(&entry, "/approvals", "#approvals", "").into_string();
        assert!(
            asked.contains("undo back to 6:0 note is on its way"),
            "{asked}"
        );
        assert!(asked.contains("come too late"), "{asked}");
        assert!(!asked.contains("Undo back to here"), "{asked}");
    }

    /// Issue #501: a connect request does not show as an approval.
    #[test]
    fn a_connect_request_shows_connected_and_skip() {
        let entry = |connect| ApprovalEntry {
            subthread: None,
            id: 7,
            tool: String::from("api_get"),
            text: String::from("Connect `acme`, then the call goes on."),
            connect,
            undo: Vec::new(),
            undo_asked: None,
            approval_ends_undo: false,
            happened: Vec::new(),
        };
        let connect = entry(Some(crate::protocol::ConnectNeed {
            integration: Some(String::from("acme")),
        }));
        for shown in [card(&connect, None), approval(&connect)] {
            let shown = shown.into_string();
            assert!(shown.contains(">Connected<"), "{shown}");
            assert!(shown.contains(">Skip<"), "{shown}");
            assert!(!shown.contains(">Approve<"), "{shown}");
        }
        for shown in [card(&entry(None), None), approval(&entry(None))] {
            let shown = shown.into_string();
            assert!(shown.contains(">Approve<"), "{shown}");
            assert!(shown.contains(">Deny<"), "{shown}");
        }
    }

    /// Issue 141: a note name shows its hidden characters as marks, in
    /// its own `bdi`, also for a name that an older store holds.
    #[test]
    fn a_note_name_shows_its_marks_in_a_bdi() {
        let notes = Answer::Notes {
            notes: vec![crate::protocol::NoteEntry {
                name: String::from("\u{202e}txt.live"),
                text: String::from("x"),
                updated_ms: 0,
            }],
        };
        let html = notes_view(&notes, None).into_string();
        assert!(!html.contains('\u{202e}'), "{html}");
        assert_eq!(
            html.matches("<bdi><span class=\"hidden-char\"").count(),
            2,
            "{html}"
        );
        assert!(
            html.contains("&lt;U+202E&gt;</span>txt.live</bdi>"),
            "{html}"
        );
    }

    /// htmx gives the focus back by id after a link swaps its own list. So
    /// each patch link has an id, and keeps it when another patch opens.
    #[test]
    fn the_patch_links_keep_the_focus() {
        let patch = |id: i64| PatchEntry {
            id,
            title: format!("Patch {id}"),
            body: String::new(),
            status: String::from("waiting"),
            base: String::from("abc"),
            diff: String::new(),
            digest: String::from("d"),
            revises: None,
            pr: None,
            pr_url: None,
            reason: None,
            warnings: Vec::new(),
            created_ms: 0,
        };
        let patches = Answer::Patches {
            repo: String::from("me/tea"),
            patches: vec![patch(1), patch(2)],
        };
        let ids = |open: i64| -> Vec<String> {
            patches_view(&patches, Some(open), None)
                .into_string()
                .split("<li><a id=\"")
                .skip(1)
                .filter_map(|rest| rest.split_once('"').map(|(id, _)| id.to_owned()))
                .collect()
        };
        let first = ids(1);
        assert_eq!(first.len(), 2);
        assert_ne!(first[0], first[1]);
        assert_eq!(first, ids(2));
    }

    /// Issue 119: the History page marks each code point of a tool call
    /// that does not show, such as the code of `propose_script`.
    #[test]
    fn a_past_tool_call_shows_its_marks() {
        let turn = PastTurn {
            from: Speaker::Assistant,
            text: String::new(),
            calls: vec![PastCall {
                tool: String::from("propose_script"),
                arguments: String::from("{\"code\": \"a\u{200b}b\"}"),
                result: Some(String::from("x\u{202e}y")),
            }],
            failed: false,
        };
        let html = past_turn(&turn).into_string();
        assert!(
            html.contains(
                "<pre class=\"arguments\">{&quot;code&quot;: &quot;a<span class=\"hidden-char\" \
                 role=\"img\" title=\"hidden character U+200B\" aria-label=\"hidden character \
                 U+200B\">&lt;U+200B&gt;</span>b&quot;}</pre>"
            ),
            "{html}"
        );
        assert!(html.contains("x<span class=\"hidden-char\""), "{html}");
        assert!(
            !html.contains('\u{200b}') && !html.contains('\u{202e}'),
            "{html}"
        );
    }
}
