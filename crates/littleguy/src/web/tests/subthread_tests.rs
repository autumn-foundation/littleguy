//! The side threads on the pages and on the owner hook (ADR
//! `a-littleguy-has-side-threads`).

#[cfg(feature = "thread-picker")]
use autumn_harvest_agent::{AgentModel, BoxFuture};
use autumn_web::test::TestResponse;
#[cfg(feature = "thread-picker")]
use littleguy_core::thread_model::ThreadModel;

use super::*;

/// A post of a page form, with the session of the owner.
async fn post(rig: &Rig, token: &str, path: &str, form: &str) -> TestResponse {
    let form = if form.is_empty() { "x=1" } else { form };
    rig.client
        .post(path)
        .header("X-CSRF-Token", token)
        .form(form)
        .send()
        .await
}

/// Opens a thread, and gives the path of its page.
async fn opened(rig: &Rig, token: &str) -> String {
    let answer = post(rig, token, "/threads", "").await;
    answer.assert_status(303);
    answer
        .headers
        .iter()
        .find(|(name, _)| name.as_str().eq_ignore_ascii_case("location"))
        .map(|(_, path)| path.clone())
        .unwrap()
}

/// Sends `text` on the page `path`, and reads its answer to the end.
async fn say(rig: &Rig, token: &str, path: &str, text: &str) -> Vec<(String, String)> {
    let reply = post(rig, token, &format!("{path}/chat"), &format!("text={text}")).await;
    reply.assert_status(200);
    let stream = rig.client.get(&stream_src(&reply)).send().await;
    stream.assert_status(200);
    events(&stream.text())
}

/// Reads `path` until it answers with content.
async fn settled(rig: &Rig, path: &str) -> TestResponse {
    for _ in 0..400 {
        let answer = rig.client.get(path).send().await;
        if answer.status.as_u16() != 204 {
            return answer;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{path} never answers with content");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_chats_in_a_thread_beside_the_main_chat() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    // The chat shows the list, with the main chat first and marked.
    let home = rig.client.get("/").send().await;
    home.assert_selector_count("#threads > a", 1);
    home.assert_selector_count("#threads > a[aria-current=page][href='/']", 1);
    home.assert_selector_count("aside.threads form[action='/threads'] button", 1);

    let path = opened(&rig, &token).await;
    let page = rig.client.get(&path).send().await;
    page.assert_status(200);
    page.assert_body_contains("A new thread.");
    page.assert_selector_count("#threads > a", 2);
    page.assert_selector_count(
        &format!("#threads > a[aria-current=page][href='{path}']"),
        1,
    );

    let answer = say(&rig, &token, &path, "sort+the+docs").await;
    let expected = "littleguy (offline): you said 'sort the docs'";
    assert_eq!(shown(&answer), expected);
    // The page keeps the turns, and the first message named the thread.
    let page = rig.client.get(&path).send().await;
    page.assert_text_contains(".thread-head h2", "sort the docs");
    page.assert_text_contains("#thread", "you said 'sort the docs'");
    page.assert_selector_count("#working", 0);
    // The main chat holds none of it.
    let home = rig.client.get("/").send().await;
    home.assert_body_contains("Say hi to littleguy.");
    home.assert_text_contains("#threads", "sort the docs");
    let list = rig.client.get("/threads?open=1").send().await;
    list.assert_status(200);
    list.assert_selector_count("a", 2);
    // The first message named the thread, so an open page takes the name.
    list.assert_text_contains("h2#thread-name[hx-swap-oob]", "sort the docs");
}

/// ADR `a-side-thread-shows-its-cost`. The offline model has no price, so
/// its cost is a floor.
#[cfg(feature = "thread-spend")]
#[tokio::test(flavor = "multi_thread")]
async fn the_page_of_a_thread_shows_its_cost() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let path = opened(&rig, &token).await;
    let page = rig.client.get(&path).send().await;
    page.assert_selector_count(".thread-head #thread-cost[hidden]", 1);
    say(&rig, &token, &path, "hello").await;
    let page = rig.client.get(&path).send().await;
    page.assert_selector_count("#thread-cost[hidden]", 0);
    page.assert_text_contains(".thread-head #thread-cost", "$0.00+ so far");
    // A page that stays open takes the cost with the list.
    let list = rig.client.get("/threads?open=1").send().await;
    list.assert_text_contains("#thread-cost[hx-swap-oob]", "$0.00+ so far");
    let home = rig.client.get("/threads").send().await;
    home.assert_selector_count("#thread-cost", 0);
}

/// Runs each choice on the offline model, unless it names `gone`.
#[cfg(feature = "thread-picker")]
#[derive(Debug)]
struct Offline;

#[cfg(feature = "thread-picker")]
impl crate::subthreads::Models for Offline {
    fn build(&self, choice: &ThreadModel) -> anyhow::Result<Arc<dyn AgentModel>> {
        anyhow::ensure!(
            choice.name.as_deref() != Some("gone"),
            "set A_KEY to use it"
        );
        Ok(Arc::new(OfflineModel::new()))
    }

    fn filled(&self, choice: &ThreadModel) -> anyhow::Result<ThreadModel> {
        Ok(choice.clone())
    }

    fn window<'a>(&'a self, _: &'a ThreadModel) -> BoxFuture<'a, Option<crate::window::Window>> {
        Box::pin(async { None })
    }
}

/// ADR `a-new-thread-names-its-model`.
#[cfg(feature = "thread-picker")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_picks_the_model_of_a_new_thread() {
    let extras = daemon::Extras {
        thread_models: Some(Arc::new(Offline)),
        ..daemon::Extras::default()
    };
    let rig = rig_extras(&config(false), None, Arc::new(OfflineModel::new()), extras).await;
    let token = sign_in(&rig).await;
    let form = "form[action='/threads']";
    let home = rig.client.get("/").send().await;
    home.assert_selector_count(&format!("{form} details"), 1);
    home.assert_selector_count(&format!("{form} details[open]"), 0);
    home.assert_selector_count(&format!("{form} select[name=provider] option"), 6);
    home.assert_selector_count("#thread-models option", 0);

    // Empty fields are a thread on the model of the main chat.
    let plain = post(&rig, &token, "/threads", "provider=&name=+&reasoning=").await;
    plain.assert_status(303);
    let page = rig.client.get("/threads/1").send().await;
    page.assert_selector_count(".thread-head .model", 0);

    let picked = "provider=openrouter&name=a%2Fb&reasoning=high";
    post(&rig, &token, "/threads", picked)
        .await
        .assert_status(303);
    let page = rig.client.get("/threads/2").send().await;
    page.assert_text(".thread-head .model", "openrouter a/b high");
    page.assert_selector_count("#thread-models option[value='a/b']", 1);

    // A refusal says why, and keeps what the owner typed.
    let refused = post(&rig, &token, "/threads", "provider=claude&name=gone").await;
    refused.assert_status(409);
    refused.assert_text_contains("main p.error", "A_KEY");
    refused.assert_selector_count("main details[open] input[name=name][value=gone]", 1);
    refused.assert_selector_count("main option[value=claude][selected]", 1);
    let unknown = post(&rig, &token, "/threads", "provider=nobody").await;
    assert!(unknown.status.is_client_error(), "{}", unknown.status);
    rig.client.get("/threads/3").send().await.assert_status(404);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_renames_archives_and_restores_a_thread() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let path = opened(&rig, &token).await;
    say(&rig, &token, &path, "hi").await;
    let named = post(&rig, &token, &format!("{path}/name"), "title=Docs").await;
    named.assert_status(303);
    let refused = post(&rig, &token, &format!("{path}/name"), "title=+").await;
    refused.assert_status(409);
    refused.assert_selector_count("main p.error", 1);
    refused.assert_selector_count(&format!("main a[href='{path}']"), 1);

    post(&rig, &token, &format!("{path}/archive"), "")
        .await
        .assert_status(303);
    // The turns stay readable, and the box goes.
    let page = rig.client.get(&path).send().await;
    page.assert_text_contains(".thread-head h2", "Docs");
    page.assert_text_contains("#thread", "you said 'hi'");
    page.assert_selector_count("#composer", 0);
    page.assert_selector_count("#threads > a", 1);
    page.assert_selector_count("#threads details[open] a", 1);
    let home = rig.client.get("/").send().await;
    home.assert_selector_count("#threads details[open]", 0);

    post(&rig, &token, &format!("{path}/restore"), "")
        .await
        .assert_status(303);
    let page = rig.client.get(&path).send().await;
    page.assert_selector_count("#composer", 1);
    // The thread goes to the main chat as a message that the owner sends.
    page.assert_selector_count("a#to-main[href='/?from=1']", 1);
    let home = rig.client.get("/?from=1").send().await;
    home.assert_text_contains("#composer textarea", "Read side thread #1");
    let home = rig.client.get("/").send().await;
    home.assert_text("#composer textarea", "");
    let unknown = rig.client.get("/threads/9").send().await;
    unknown.assert_status(404);
    unknown.assert_body_contains("There is no thread #9.");
}

/// A page that opens in the middle of a turn gets the turns once it ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_joins_a_turn_that_runs() {
    let (entered, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let model = Gated {
        entered: Arc::clone(&entered),
        gate: Arc::clone(&gate),
    };
    let rig = rig_on(&config(false), None, Arc::new(model)).await;
    let token = sign_in(&rig).await;
    let path = opened(&rig, &token).await;
    let reply = post(&rig, &token, &format!("{path}/chat"), "text=hi").await;
    reply.assert_status(200);
    entered.notified().await;
    let page = rig.client.get(&path).send().await;
    page.assert_text_contains("#threads", "working");
    let ended = page.selector_attr("#working", "hx-get");
    let ended = ended.into_iter().flatten().next().unwrap();
    rig.client.get(&ended).send().await.assert_status(204);
    gate.notify_one();
    let turns = settled(&rig, &ended).await;
    turns.assert_status(200);
    turns.assert_selector_count("#joined-end", 1);
    let html = turns.text();
    let (replacement, _) = html.split_once("hx-swap-oob").unwrap();
    assert!(replacement.contains("joined-end"));
    turns.assert_body_contains("beforeend:#thread");
    turns.assert_selector_count(".msg.lg", 1);
}

#[cfg(feature = "sandbox")]
#[tokio::test(flavor = "multi_thread")]
async fn each_page_shows_the_calls_that_wait_for_it() {
    let rig = asking_rig().await;
    let token = sign_in(&rig).await;
    let (one, two) = (opened(&rig, &token).await, opened(&rig, &token).await);
    let ask = "use run_code {\"runtime\": \"sh\", \"code\": \"echo hi\"}".replace(' ', "+");
    say(&rig, &token, &one, &ask).await;

    // The thread shows its card, and the other thread shows none.
    let page = rig.client.get(&one).send().await;
    page.assert_selector_count("#pending .approval", 1);
    page.assert_text_contains("#threads", "waiting for you");
    page.assert_text_contains("#pending", "littleguy asks to use");
    let other = rig.client.get(&two).send().await;
    other.assert_selector_count("#pending .approval", 0);
    // The main chat shows it too, and names the thread.
    let home = rig.client.get("/").send().await;
    home.assert_selector_count(&format!("#pending .approval a[href='{one}']"), 1);
    let manage = rig.client.get("/approvals").send().await;
    manage.assert_selector_count(&format!("#approvals a[href='{one}']"), 1);

    // The owner decides on the main chat. The answer stays in the thread.
    let approve = home.selector_attr("button.approve", "hx-post");
    let approve = approve.into_iter().flatten().next().unwrap();
    let pressed = post(&rig, &token, &approve, "").await;
    pressed.assert_status(200);
    let result = pressed.selector_attr(".approval.decided", "hx-get");
    let result = result.into_iter().flatten().next().unwrap();
    let answer = settled(&rig, &result).await;
    answer.assert_selector_count(&format!("p.note a[href='{one}']"), 1);
    answer.assert_selector_count("#pending .approval", 0);
    assert!(!answer.text().contains("saved"), "the answer is not here");
    let page = rig.client.get(&one).send().await;
    page.assert_text_contains("#thread", "saved");

    // On its own page, the answer joins the thread.
    say(&rig, &token, &two, &ask).await;
    let page = rig.client.get(&two).send().await;
    let approve = page.selector_attr("button.approve", "hx-post");
    let approve = approve.into_iter().flatten().next().unwrap();
    let pressed = post(&rig, &token, &approve, "").await;
    let result = pressed.selector_attr(".approval.decided", "hx-get");
    let result = result.into_iter().flatten().next().unwrap();
    settled(&rig, &result).await.assert_body_contains("saved");
}

/// The list and a page that opens in the middle of a turn say which tool
/// call runs (ADR `a-side-thread-says-what-it-does-now`).
#[cfg(all(feature = "sandbox", feature = "thread-steps"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_page_says_what_a_thread_does_now() {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let backend = Echo {
        gate: Some(Arc::clone(&gate)),
    };
    let rig = code_rig(littleguy_core::SandboxApprove::Dangerous, backend).await;
    let token = sign_in(&rig).await;
    let path = opened(&rig, &token).await;
    let ask = "use run_code {\"runtime\": \"sh\", \"code\": \"echo hi\"}".replace(' ', "+");
    let form = format!("text={ask}");
    let reply = post(&rig, &token, &format!("{path}/chat"), &form).await;
    reply.assert_status(200);
    let list = async {
        loop {
            let list = rig.client.get("/threads").send().await;
            if list.selector_count("#thread-1 .step") > 0 {
                return list;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let list = tokio::time::timeout(std::time::Duration::from_secs(30), list)
        .await
        .expect("the list says what the thread runs");
    list.assert_text_contains("#thread-1 .step", "Running echo hi");
    // The page shows the call, so its next look brings nothing new.
    let page = rig.client.get(&path).send().await;
    let of = |answer: &TestResponse, name| {
        let found = answer.selector_attr("#working", name);
        found.into_iter().flatten().next()
    };
    assert_eq!(of(&page, "data-step").as_deref(), Some("Running echo hi"));
    let ended = of(&page, "hx-get").unwrap();
    rig.client.get(&ended).send().await.assert_status(204);
    // A page that shows no call yet learns of it, and goes on to ask.
    let (stale, _) = ended.split_once("&step=").unwrap();
    let fresh = rig.client.get(stale).send().await;
    fresh.assert_status(200);
    assert_eq!(of(&fresh, "data-step").as_deref(), Some("Running echo hi"));
    assert_eq!(of(&fresh, "hx-get").as_deref(), Some(ended.as_str()));
    gate.add_permits(1);
    let turns = settled_turns(&rig, &ended).await;
    let html = turns.text();
    let (replacement, _) = html.split_once("hx-swap-oob").unwrap();
    assert!(replacement.contains("joined-end"));
    turns.assert_body_contains("beforeend:#thread");
    let list = rig.client.get("/threads").send().await;
    list.assert_selector_count("#thread-1 .step", 0);
}

/// Reads `path` until the turn that it waits for ended.
#[cfg(all(feature = "sandbox", feature = "thread-steps"))]
async fn settled_turns(rig: &Rig, path: &str) -> TestResponse {
    for _ in 0..400 {
        let answer = rig.client.get(path).send().await;
        if answer.status.as_u16() == 200 && answer.selector_count("#working") == 0 {
            return answer;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the turn behind {path} never ends");
}

/// The hook of a control plane streams a chat of a thread, and ends with
/// the status of the whole assistant.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hook_streams_a_thread() {
    let rig = rig(&owner_hooked()).await;
    let call = |request: &str| format!(r#"{{"owner":"mark","request":{request}}}"#);
    let open = call(r#"{"kind":"subthread_open","key":"k-1"}"#);
    let answer = answer_of(&owner_call(&rig.client, Some(OWNER_TOKEN), &open).await);
    let Response::Subthread { entry } = answer else {
        panic!("a new thread answers itself: {answer:?}");
    };
    let chat = |thread: u32| {
        call(&format!(
            r#"{{"kind":"in_subthread","thread":{thread},"request":{{"kind":"chat_stream","message_id":"m-1","text":"hi"}}}}"#
        ))
    };
    let streamed = owner_call(&rig.client, Some(OWNER_TOKEN), &chat(entry.id.get())).await;
    streamed.assert_status(200);
    let text = streamed.text();
    assert!(text.lines().count() >= 3, "{text}");
    assert!(
        text.contains("littleguy (offline): you said 'hi'"),
        "{text}"
    );
    assert!(
        text.lines().last().unwrap().contains("next_wake_ms"),
        "{text}"
    );
    let unknown = owner_call(&rig.client, Some(OWNER_TOKEN), &chat(9)).await;
    let answer: Response = serde_json::from_str(unknown.text().lines().next().unwrap()).unwrap();
    assert!(matches!(answer, Response::Error { .. }), "{answer:?}");
    let history = owner_call(
        &rig.client,
        Some(OWNER_TOKEN),
        &call(r#"{"kind":"history"}"#),
    )
    .await;
    assert!(matches!(
        answer_of(&history),
        Response::History { turns } if turns.is_empty()
    ));
}

/// ADR `a-side-thread-keeps-an-unanswered-message`: the page of a thread
/// shows a message that got no answer, and its buttons move it once.
#[cfg(feature = "thread-resend")]
#[tokio::test(flavor = "multi_thread")]
async fn the_page_of_a_thread_shows_a_message_with_no_answer() {
    use littleguy_core::SubthreadId;
    use littleguy_stores::SqliteStores;

    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let path = opened(&rig, &token).await;
    let page = rig.client.get(&path).send().await;
    page.assert_selector_count("#unanswered", 1);
    page.assert_selector_count("#unanswered button", 0);
    let id = SubthreadId::new(1).unwrap();
    let memory = crate::memory::path_for(&rig.marker.with_file_name("lg.db"));
    let stores = SqliteStores::open(memory).unwrap();
    let fails = |key: &str, text: &str| {
        let ask = stores.wake_subthread(id, key, text, 1_000).unwrap();
        stores.fail_ask(ask.unwrap(), "HTTP 500 <b>").unwrap();
        ask.unwrap()
    };
    let (one, two) = (fails("w-1", "pull <main>"), fails("w-2", "then test"));

    let page = rig.client.get(&path).send().await;
    page.assert_text_contains("#unanswered", "pull <main>");
    page.assert_text_contains("#unanswered .error", "HTTP 500 <b>");
    page.assert_selector_count("#unanswered button", 4);
    assert!(!page.text().contains("A new thread."), "a message came");
    // A page that stays open takes them with the list.
    let list = rig.client.get("/threads?open=1").send().await;
    list.assert_selector_count("#unanswered[hx-swap-oob] .approval", 2);
    list.assert_text_contains("#thread-1 .state", "no answer");

    let gone = post(
        &rig,
        &token,
        &format!("{path}/unanswered/{two}/dismiss"),
        "",
    )
    .await;
    gone.assert_status(200);
    let resend = format!("{path}/unanswered/{one}/resend");
    let sent = post(&rig, &token, &resend, "").await;
    sent.assert_status(200);
    let to = sent
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("hx-redirect"));
    assert_eq!(to.map(|(_, to)| to.as_str()), Some(path.as_str()));
    let again = post(&rig, &token, &resend, "").await;
    again.assert_body_contains("no such message");
    let page = loop {
        let page = rig.client.get(&path).send().await;
        if page.text().contains("you said") {
            break page;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    page.assert_selector_count("#unanswered button", 0);
}

/// ADR `a-side-thread-goes-on-after-an-early-stop`: the page of a thread
/// says why its last turn stopped early, and its button lets the work go on
/// once.
#[cfg(feature = "thread-go-on")]
#[tokio::test(flavor = "multi_thread")]
async fn the_page_of_a_thread_says_why_it_stopped_early() {
    use littleguy_core::SubthreadId;
    use littleguy_core::early_stop::EarlyStop;
    use littleguy_core::subthread::Event;
    use littleguy_stores::SqliteStores;
    use littleguy_stores::subthreads::TurnEnd;

    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let path = opened(&rig, &token).await;
    let page = rig.client.get(&path).send().await;
    page.assert_selector_count("#early-stop", 1);
    page.assert_selector_count("#early-stop .approval", 0);
    let id = SubthreadId::new(1).unwrap();
    let memory = crate::memory::path_for(&rig.marker.with_file_name("lg.db"));
    let stores = SqliteStores::open(memory).unwrap();
    let stops = |goes_on| {
        let end = TurnEnd::Early(EarlyStop {
            reason: String::from("No <b> left"),
            goes_on,
        });
        stores.move_subthread(id, Event::Start, 1_000).unwrap();
        stores.end_subthread(id, 2_000, &end).unwrap();
    };
    stops(false);
    let page = rig.client.get(&path).send().await;
    page.assert_text_contains("#early-stop", "No <b> left.");
    page.assert_text_contains("#early-stop", "in another way");
    page.assert_selector_count("#early-stop button", 0);
    let on = format!("{path}/go-on");
    let refused = post(&rig, &token, &on, "").await;
    refused.assert_body_contains("would stop the same way again");

    stops(true);
    // A page that stays open takes it with the list.
    let list = rig.client.get("/threads?open=1").send().await;
    list.assert_selector_count("#early-stop[hx-swap-oob] button", 1);
    list.assert_text_contains("#thread-1 .state", "stopped early");
    let sent = post(&rig, &token, &on, "").await;
    sent.assert_status(200);
    let to = sent
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("hx-redirect"));
    assert_eq!(to.map(|(_, to)| to.as_str()), Some(path.as_str()));
    let page = loop {
        let page = rig.client.get(&path).send().await;
        if page.text().contains("you said") {
            break page;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    page.assert_selector_count("#early-stop .approval", 0);
    page.assert_text_contains("#thread", "Go on from where you stopped.");
}
