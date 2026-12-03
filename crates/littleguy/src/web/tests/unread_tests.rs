//! The unread marker of the chat: the badge, the tab title and the poll.

use autumn_web::test::TestResponse;

use super::*;

/// Makes the assistant speak on its own, as a tick with news does.
async fn news(rig: &Rig, id: &str) {
    let text = format!("{}\nany news", crate::wake::HEARTBEAT_MARK);
    let answer = rig
        .handle
        .ask(Request::Chat {
            message_id: String::from(id),
            text,
        })
        .await
        .unwrap();
    assert!(matches!(answer, Response::Reply { .. }));
}

/// The count on the Chat badge of `page`.
fn badge(page: &TestResponse) -> String {
    page.selector_attr("#unread", "data-count")
        .into_iter()
        .flatten()
        .next()
        .unwrap()
}

/// The title of `page`.
fn title(page: &TestResponse) -> String {
    page.selector_text("title").into_iter().next().unwrap()
}

/// The URL of the next poll of the chat page `page`, with `hidden`.
fn poll_url(page: &TestResponse, hidden: bool) -> String {
    let vals = page
        .selector_attr("#news", "hx-vals")
        .into_iter()
        .flatten()
        .next()
        .unwrap();
    let vals: serde_json::Value = serde_json::from_str(&vals).unwrap();
    // Each value is a string, so a print keeps all of its 64 bits in JS.
    let turns = vals["turns"].as_str().unwrap();
    let tail = vals["tail"].as_str().unwrap();
    format!(
        "/chat/news?turns={turns}&tail={tail}&hidden={}",
        u8::from(hidden)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_badge_counts_news_and_opening_the_chat_clears_it() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let page = rig.client.get("/workspace").send().await;
    assert_eq!(badge(&page), "0");
    assert_eq!(title(&page), "Workspace - littleguy");

    // A tick with news: every page shows it.
    news(&rig, "n-1").await;
    for (path, name) in [
        ("/workspace", "Workspace"),
        ("/history", "History"),
        ("/manage", "Manage"),
    ] {
        let page = rig.client.get(path).send().await;
        assert_eq!(badge(&page), "1", "{path}");
        assert_eq!(title(&page), format!("(1) {name} - littleguy"), "{path}");
    }
    // A page that is not the chat polls the badge.
    let polled = rig.client.get("/chat/unread").send().await;
    polled.assert_status(200);
    assert_eq!(badge(&polled), "1");
    polled.assert_attr("#unread", "hx-get", "/chat/unread");
    polled.assert_attr("#unread", "hx-trigger", "every 60s");
    // A screen reader reads the count as words.
    polled.assert_body_contains("1 new");

    // The chat shows the turn, and marks it seen.
    let chat = rig.client.get("/").send().await;
    chat.assert_selector_count("#thread .unprompted", 1);
    assert_eq!(badge(&chat), "0");
    assert_eq!(title(&chat), "Chat - littleguy");
    let page = rig.client.get("/workspace").send().await;
    assert_eq!(badge(&page), "0");
    assert_eq!(title(&page), "Workspace - littleguy");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_poll_appends_news_once_and_marks_it_seen_while_visible() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let chat = rig.client.get("/").send().await;

    // Nothing new yet.
    let quiet = rig.client.get(&poll_url(&chat, false)).send().await;
    quiet.assert_status(200);
    quiet.assert_selector_count(".unprompted", 0);

    // News comes while the tab is hidden: the poll appends it, and the
    // badge and the title keep it until the owner looks.
    news(&rig, "n-1").await;
    let hidden = rig.client.get(&poll_url(&chat, true)).send().await;
    hidden.assert_status(200);
    hidden.assert_selector_count(".unprompted", 1);
    hidden.assert_attr("div.news", "hx-swap-oob", "beforeend:#thread");
    assert_eq!(badge(&hidden), "1");
    assert_eq!(badge(&rig.client.get("/workspace").send().await), "1");

    // The tab shows again: the next poll appends nothing new, and marks
    // the news seen.
    let shown = rig.client.get(&poll_url(&hidden, false)).send().await;
    shown.assert_selector_count(".unprompted", 0);
    assert_eq!(badge(&shown), "0");
    assert_eq!(badge(&rig.client.get("/workspace").send().await), "0");

    // A turn of the owner shows on the page already, so the poll skips it.
    chat_on(&rig, &token, "hi").await;
    let after = rig.client.get(&poll_url(&shown, false)).send().await;
    after.assert_selector_count("div.news .msg", 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_offers_a_notification_and_the_poll_needs_the_owner() {
    let rig = rig(&config(false)).await;
    // No session: no count, no turns.
    rig.client
        .get("/chat/unread")
        .send()
        .await
        .assert_status(401);
    rig.client
        .get("/chat/news?turns=0&tail=&hidden=0")
        .send()
        .await
        .assert_status(401);
    sign_in(&rig).await;
    // A bad mark is a bad request.
    for bad in [
        "/chat/news?turns=x&tail=&hidden=0",
        "/chat/news?turns=0&tail=a&hidden=0",
        "/chat/news?turns=0&tail=1,,2&hidden=0",
        "/chat/news?turns=4&tail=1,2,3,4&hidden=0",
    ] {
        rig.client.get(bad).send().await.assert_status(400);
    }
    rig.client
        .get("/chat/news?turns=0&tail=&hidden=0")
        .send()
        .await
        .assert_status(200);
    let chat = rig.client.get("/").send().await;
    // The chat script shows the button only where the browser can notify.
    chat.assert_selector("button#notify[hidden]");
    chat.assert_attr("#news", "hx-trigger", "every 60s, lg-visible");
    chat.assert_attr("#news", "hx-sync", "this:replace");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_conversation_starts_the_poll_over() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    chat_on(&rig, &token, "hi").await;
    let chat = rig.client.get("/").send().await;
    assert_ne!(poll_url(&chat, false), "/chat/news?turns=0&tail=&hidden=0");

    // The thread starts over, and so does the mark of the poller.
    let cleared = rig
        .client
        .post("/new")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    cleared.assert_status(200);
    cleared.assert_attr("#news", "hx-swap-oob", "true");
    assert_eq!(
        poll_url(&cleared, false),
        "/chat/news?turns=0&tail=&hidden=0"
    );

    // News after the new start shows once, and nothing older comes back.
    news(&rig, "n-1").await;
    let polled = rig.client.get(&poll_url(&cleared, false)).send().await;
    polled.assert_selector_count("div.news .msg", 1);
    polled.assert_selector_count(".unprompted", 1);
}

/// Sends `text` as the owner from the chat page, and waits for its answer.
async fn chat_on(rig: &Rig, token: &str, text: &str) {
    let events = chat(rig, token, text).await;
    assert!(events.iter().any(|(name, _)| name == "done"));
}
