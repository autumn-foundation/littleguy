use std::collections::HashMap;
use std::sync::Mutex;

use autumn_harvest_agent::reversibility::{
    CompensationStatus, Inverse, Reversibility, TargetRef, UndoToken, lint_tool,
};
use autumn_harvest_agent::{AuthorizationRequest, ErrorKind, RunId};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::*;

/// A fake Google. It answers each method and endpoint with a set reply,
/// or 404, and keeps each request.
#[derive(Debug, Default)]
struct FakeGoogle {
    replies: Mutex<HashMap<(String, String), (u16, Value)>>,
    seen: Mutex<Vec<ApiRequest>>,
    /// Whether the owner has no connected account, so each call asks
    /// them to connect one.
    disconnected: Mutex<bool>,
}

impl FakeGoogle {
    fn reply(&self, method: &str, endpoint: &str, status: u16, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .insert((method.to_owned(), endpoint.to_owned()), (status, body));
    }

    fn seen(&self) -> Vec<ApiRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl GoogleApi for FakeGoogle {
    fn send_with(
        &self,
        request: ApiRequest,
        _reach: Reach,
    ) -> BoxFuture<'_, Result<ApiResponse, AgentError>> {
        let key = (request.method.to_owned(), request.endpoint.clone());
        self.seen.lock().unwrap().push(request);
        if *self.disconnected.lock().unwrap() {
            let ask = AgentError::authorization_required(AuthorizationRequest::new("google"));
            return Box::pin(std::future::ready(Err(ask)));
        }
        let reply = self.replies.lock().unwrap().get(&key).cloned();
        let response = reply.map_or_else(
            || ApiResponse {
                status: 404,
                body: br#"{"error":{"message":"Not Found"}}"#.to_vec(),
            },
            |(status, body)| ApiResponse {
                status,
                body: serde_json::to_vec(&body).unwrap(),
            },
        );
        Box::pin(std::future::ready(Ok(response)))
    }
}

/// Each test of the calls has a run that may write.
#[derive(Debug)]
struct Full;

impl Reaches for Full {
    fn reach(&self, _run_id: &str, _tool: &str) -> Reach {
        Reach::Full
    }
}

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("run-1"), String::from("call-1"))
}

fn tools(fake: &Arc<FakeGoogle>) -> Vec<Arc<dyn Tool>> {
    let api: Arc<dyn GoogleApi> = Arc::clone(fake) as Arc<dyn GoogleApi>;
    google_tools(&api, &(Arc::new(Full) as Arc<dyn Reaches>), true, true)
}

async fn run(fake: &Arc<FakeGoogle>, name: &str, input: Value) -> Result<Value, AgentError> {
    let all = tools(fake);
    let tool = all.iter().find(|t| t.name() == name).unwrap();
    tool.execute(input, &ctx()).await
}

fn headers(pairs: &[(&str, &str)]) -> Value {
    Value::Array(
        pairs
            .iter()
            .map(|(n, v)| json!({"name": n, "value": v}))
            .collect(),
    )
}

/// The decoded raw message of a sent or drafted request body.
fn raw_text(raw: &Value) -> String {
    let bytes = URL_SAFE_NO_PAD.decode(raw.as_str().unwrap()).unwrap();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn the_tools_carry_their_effects_and_labels() {
    let fake = Arc::new(FakeGoogle::default());
    let all = tools(&fake);
    let names: Vec<&str> = all.iter().map(|t| t.name()).collect();
    assert_eq!(
        names,
        [
            "mail_search",
            "mail_read",
            "mail_draft",
            "mail_send",
            "calendar_events",
            "calendar_create",
            "calendar_invite"
        ]
    );
    let find = |n: &str| all.iter().find(|t| t.name() == n).unwrap();
    assert_eq!(find("mail_read").effect(), ToolEffect::ReadOnly);
    assert_eq!(
        find("mail_read").labels(),
        [labels::UNTRUSTED_INPUT, labels::PRIVATE_DATA]
    );
    assert_eq!(find("mail_send").effect(), ToolEffect::External);
    assert_eq!(find("mail_send").labels(), [] as [String; 0]);
    assert_eq!(find("calendar_create").effect(), ToolEffect::Write);
    for tool in &all {
        assert_ne!(tool.description(), "");
        assert_eq!(tool.input_schema()["type"], "object");
    }
    let api: Arc<dyn GoogleApi> = fake;
    assert_eq!(
        google_tools(&api, &(Arc::new(Full) as Arc<dyn Reaches>), true, false).len(),
        4
    );
    assert_eq!(
        google_tools(&api, &(Arc::new(Full) as Arc<dyn Reaches>), false, true).len(),
        3
    );
    assert!(format!("{:?}", all[0]).contains("MailSearch"));
}

#[test]
fn each_send_and_each_invite_waits() {
    assert_eq!(approval_reason("mail_send", &json!({})), Some(SEND_REASON));
    assert_eq!(approval_reason("mail_draft", &json!({})), None);
    let invite = json!({"attendees": ["a@x.org"]});
    assert_eq!(
        approval_reason("calendar_invite", &invite),
        Some(INVITE_REASON)
    );
    assert_eq!(
        approval_reason("calendar_invite", &json!({})),
        Some(INVITE_REASON),
        "an invite waits even before its attendees are checked"
    );
    assert_eq!(approval_reason("calendar_create", &invite), None);
    assert_eq!(approval_reason("calendar_create", &json!({})), None);
    assert_eq!(approval_reason("web_fetch", &invite), None);
}

#[tokio::test]
async fn a_search_lists_each_mail_with_its_headers() {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "GET",
        "/gmail/v1/users/me/messages",
        200,
        json!({"messages": [{"id": "m1", "threadId": "t1"}]}),
    );
    fake.reply(
        "GET",
        "/gmail/v1/users/me/messages/m1",
        200,
        json!({"threadId": "t1", "snippet": "see you", "payload": {"headers": headers(&[
            ("From", "Ana <ana@x.org>"), ("Subject", "Lunch"), ("Date", "Mon"),
        ])}}),
    );
    let found = run(
        &fake,
        "mail_search",
        json!({"query": "from:ana", "max": 9999}),
    )
    .await
    .unwrap();
    assert_eq!(found["messages"][0]["subject"], "Lunch");
    assert_eq!(found["messages"][0]["from"], "Ana <ana@x.org>");
    assert_eq!(found["messages"][0]["snippet"], "see you");
    let seen = fake.seen();
    assert!(
        seen[0]
            .params
            .contains(&(String::from("q"), String::from("from:ana")))
    );
    assert!(
        seen[0]
            .params
            .contains(&(String::from("maxResults"), MAIL_MAX_RESULTS.to_string())),
        "the bound is clamped"
    );
    assert_eq!(
        seen[1]
            .params
            .iter()
            .filter(|(n, _)| n == "metadataHeaders")
            .count(),
        4
    );
}

#[tokio::test]
async fn a_read_returns_the_text_of_the_mail() {
    let fake = Arc::new(FakeGoogle::default());
    let data = URL_SAFE_NO_PAD.encode("Hello there");
    fake.reply(
        "GET",
        "/gmail/v1/users/me/messages/m1",
        200,
        json!({"threadId": "t1", "payload": {
            "mimeType": "text/plain",
            "headers": headers(&[("Subject", "Hi")]),
            "body": {"data": data},
        }}),
    );
    let read = run(&fake, "mail_read", json!({"id": "m1"})).await.unwrap();
    assert_eq!(read["text"], "Hello there");
    assert_eq!(read["subject"], "Hi");
    assert_eq!(read["truncated"], false);
    assert_eq!(read["length"], 11);
    let on = run(&fake, "mail_read", json!({"id": "m1", "offset": 6}))
        .await
        .unwrap();
    assert_eq!(on["text"], "there");
    let bad = run(&fake, "mail_read", json!({"id": "../drafts"}))
        .await
        .unwrap_err();
    assert!(bad.to_string().contains("not a Gmail id"));
    assert!(fake.seen().len() == 2, "a bad id sends nothing");
}

#[tokio::test]
async fn a_send_goes_out_once_with_exactly_the_mail() {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "POST",
        "/gmail/v1/users/me/messages/send",
        200,
        json!({"id": "s1", "threadId": "t9"}),
    );
    let sent = run(
        &fake,
        "mail_send",
        json!({"to": "ana@x.org", "subject": "Lunch", "body": "Yes, noon."}),
    )
    .await
    .unwrap();
    assert_eq!(sent["sent"], true);
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    let body = seen[0].body.as_ref().unwrap();
    assert!(body.get("threadId").is_none());
    let text = raw_text(&body["raw"]);
    assert!(text.starts_with("To: ana@x.org\r\nSubject: Lunch\r\n"));
    let encoded = text.split("\r\n\r\n").nth(1).unwrap().replace("\r\n", "");
    assert_eq!(STANDARD.decode(encoded).unwrap(), b"Yes, noon.");
}

#[tokio::test]
async fn a_reply_stays_in_its_thread() {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "GET",
        "/gmail/v1/users/me/messages/m1",
        200,
        json!({"threadId": "t1", "payload": {"headers": headers(&[("Message-ID", "<a@x>")])}}),
    );
    fake.reply(
        "POST",
        "/gmail/v1/users/me/drafts",
        200,
        json!({"id": "d1"}),
    );
    let drafted = run(
        &fake,
        "mail_draft",
        json!({"to": "ana@x.org", "subject": "Re: Lunch", "body": "Yes", "reply_to": "m1"}),
    )
    .await
    .unwrap();
    assert_eq!(drafted["draft_id"], "d1");
    let seen = fake.seen();
    let message = &seen[1].body.as_ref().unwrap()["message"];
    assert_eq!(message["threadId"], "t1");
    assert!(raw_text(&message["raw"]).contains("In-Reply-To: <a@x>\r\n"));
}

#[tokio::test]
async fn a_bad_mail_is_refused_before_any_call() {
    let fake = Arc::new(FakeGoogle::default());
    let header = run(
        &fake,
        "mail_send",
        json!({"to": "ana@x.org\r\nBcc: eve@x.org", "subject": "s", "body": "b"}),
    )
    .await
    .unwrap_err();
    assert_eq!(header.kind(), ErrorKind::Refused);
    let missing = run(&fake, "mail_send", json!({"to": "ana@x.org"}))
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("`subject`"));
    assert_eq!(fake.seen(), [] as [super::ApiRequest; 0]);
}

/// A write that broke a rule, or that Google refused, changed nothing. Any
/// other kind than `Refused` reads as an unknown outcome, and holds the
/// next call of the tool (issue #656).
#[tokio::test]
async fn a_write_that_changed_nothing_is_a_refusal() {
    let fake = Arc::new(FakeGoogle::default());
    let event = json!({"summary": "Lunch", "start": "noon", "end": "later"});
    let mail = json!({"to": "a@x.org", "subject": "s", "body": "b"});
    let with = |base: &Value, key: &str, value: Value| {
        let mut input = base.clone();
        input[key] = value;
        input
    };
    for (name, input) in [
        ("mail_draft", json!({"to": "a@x.org", "subject": "s"})),
        (
            "mail_draft",
            with(&mail, "to", json!("a@x.org\r\nBcc: b@x")),
        ),
        ("mail_draft", with(&mail, "reply_to", json!("../m"))),
        // The fake knows no mail `gone`, so the read before the write fails.
        ("mail_draft", with(&mail, "reply_to", json!("gone"))),
        ("mail_send", json!({"to": "a@x.org"})),
        ("calendar_create", json!({"summary": "Lunch"})),
        (
            "calendar_create",
            with(&event, "attendees", json!(["a@x.org"])),
        ),
        ("calendar_invite", event.clone()),
        ("calendar_invite", with(&event, "attendees", json!([7]))),
    ] {
        let error = tool(&fake, name)
            .execute_effect(input.clone(), &ctx())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{name} {input}: {error}");
    }
    assert!(fake.seen().iter().all(|sent| sent.method == "GET"));

    let events = "/calendar/v3/calendars/primary/events";
    for (status, kind) in [
        (400, ErrorKind::Refused),
        (403, ErrorKind::Refused),
        (408, ErrorKind::Tool),
        (500, ErrorKind::Tool),
        (503, ErrorKind::Tool),
    ] {
        fake.reply("POST", events, status, json!({}));
        let error = tool(&fake, "calendar_create")
            .execute_effect(event.clone(), &ctx())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{status}: {error}");
    }
}

/// A server error on the read before a write changed nothing either, and
/// a missing account still asks for one.
#[tokio::test]
async fn a_failed_read_before_a_draft_is_a_refusal() {
    let fake = Arc::new(FakeGoogle::default());
    let mut input = draft_input();
    input["reply_to"] = json!("m9");
    fake.reply("GET", "/gmail/v1/users/me/messages/m9", 500, json!({}));
    let draft = tool(&fake, "mail_draft");
    let error = draft.execute_effect(input.clone(), &ctx()).await;
    assert_eq!(error.unwrap_err().kind(), ErrorKind::Refused);
    *fake.disconnected.lock().unwrap() = true;
    let error = draft.execute_effect(input, &ctx()).await;
    assert_eq!(error.unwrap_err().kind(), ErrorKind::AuthorizationRequired);
}

#[tokio::test]
async fn google_errors_reach_the_model() {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "GET",
        "/gmail/v1/users/me/messages",
        403,
        json!({"error": {"message": "Insufficient Permission"}}),
    );
    let denied = run(&fake, "mail_search", json!({"query": "x"}))
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("403: Insufficient Permission"));
    let missing = run(&fake, "mail_read", json!({"id": "gone"}))
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("404"));
}

#[tokio::test]
async fn events_are_listed_between_two_times() {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "GET",
        "/calendar/v3/calendars/primary/events",
        200,
        json!({"items": [
            {"id": "e1", "summary": "Standup", "start": {"dateTime": "2026-11-10T09:00:00Z"},
             "end": {"dateTime": "2026-11-10T09:15:00Z"},
             "attendees": [{"email": "bo@x.org"}], "organizer": {"email": "me@x.org"}},
            {"id": "e2", "summary": "Holiday", "start": {"date": "2026-11-11"}, "end": {"date": "2026-11-12"}},
        ]}),
    );
    let listed = run(
        &fake,
        "calendar_events",
        json!({"from": "2026-11-10T00:00:00Z", "to": "2026-11-12T00:00:00Z"}),
    )
    .await
    .unwrap();
    assert_eq!(listed["events"][0]["attendees"], json!(["bo@x.org"]));
    assert_eq!(listed["events"][0]["organizer"], "me@x.org");
    assert_eq!(listed["events"][1]["start"], "2026-11-11");
    let params = &fake.seen()[0].params;
    assert!(params.contains(&(String::from("singleEvents"), String::from("true"))));
}

#[tokio::test]
async fn an_event_never_invites_and_an_invite_always_does() {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "POST",
        "/calendar/v3/calendars/primary/events",
        200,
        json!({"id": "e1", "etag": "\"1\"", "htmlLink": "https://calendar.google.com/e1"}),
    );
    let base = json!({"summary": "Focus", "start": "2026-11-10T09:00:00Z",
                      "end": "2026-11-10T10:00:00Z", "location": "home"});
    let alone = run(&fake, "calendar_create", base.clone()).await.unwrap();
    assert_eq!(alone["link"], "https://calendar.google.com/e1");
    let mut invite = base;
    invite["attendees"] = json!(["bo@x.org"]);
    run(&fake, "calendar_invite", invite.clone()).await.unwrap();
    let seen = fake.seen();
    let updates = |i: usize| {
        seen[i]
            .params
            .iter()
            .find(|(n, _)| n == "sendUpdates")
            .map(|(_, v)| v.clone())
    };
    assert_eq!(updates(0).as_deref(), Some("none"));
    assert_eq!(updates(1).as_deref(), Some("all"));
    assert!(seen[0].body.as_ref().unwrap().get("attendees").is_none());
    assert_eq!(seen[0].body.as_ref().unwrap()["location"], "home");
    assert_eq!(
        seen[1].body.as_ref().unwrap()["attendees"],
        json!([{"email": "bo@x.org"}])
    );
    // A create with guests names the tool that invites, and sends nothing.
    let refused = run(&fake, "calendar_create", invite).await.unwrap_err();
    assert!(refused.to_string().contains("calendar_invite"), "{refused}");
    let lonely = run(
        &fake,
        "calendar_invite",
        json!({"summary": "x", "start": "a", "end": "b"}),
    )
    .await
    .unwrap_err();
    assert!(lonely.to_string().contains("calendar_create"), "{lonely}");
    let bad = run(
        &fake,
        "calendar_invite",
        json!({"summary": "x", "start": "a", "end": "b", "attendees": ["not an address"]}),
    )
    .await
    .unwrap_err();
    assert!(bad.to_string().contains("not an email address"));
    assert_eq!(fake.seen().len(), 2, "a refused call sends nothing");
}

/// The tool `name` of a fake Google.
fn tool(fake: &Arc<FakeGoogle>, name: &str) -> Arc<dyn Tool> {
    tools(fake).into_iter().find(|t| t.name() == name).unwrap()
}

/// The token of one `execute_effect` of `name` with `input`.
async fn token_of(fake: &Arc<FakeGoogle>, name: &str, input: Value) -> UndoToken {
    let executed = tool(fake, name)
        .execute_effect(input, &ctx())
        .await
        .unwrap();
    *executed.undo.unwrap()
}

/// The status of one undo of `token` by the tool `name`.
async fn undo(fake: &Arc<FakeGoogle>, name: &str, token: &UndoToken) -> CompensationStatus {
    tool(fake, name).compensate(token, &ctx()).await.unwrap()
}

/// The method and endpoint of each request that the fake saw.
fn calls(fake: &FakeGoogle) -> Vec<(String, String)> {
    fake.seen()
        .into_iter()
        .map(|r| (r.method.to_owned(), r.endpoint))
        .collect()
}

const DRAFT: &str = "/gmail/v1/users/me/drafts/d1";

fn draft_input() -> Value {
    json!({"to": "ana@x.org", "subject": "Lunch", "body": "Noon?"})
}

/// A fake Google that saved the draft `d1` with the message `m1`.
fn drafted() -> Arc<FakeGoogle> {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "POST",
        "/gmail/v1/users/me/drafts",
        200,
        json!({"id": "d1", "message": {"id": "m1", "threadId": "t1"}}),
    );
    fake
}

#[test]
fn a_draft_and_an_event_declare_an_undo_and_a_send_does_not() {
    let fake = Arc::new(FakeGoogle::default());
    for name in ["mail_draft", "calendar_create"] {
        let found = tool(&fake, name);
        assert_eq!(found.reversibility(), Reversibility::Residue, "{name}");
        assert!(found.compensates(), "{name}");
        assert_eq!(lint_tool(found.as_ref()), Vec::new(), "{name}");
    }
    for name in ["mail_send", "calendar_invite"] {
        let found = tool(&fake, name);
        assert_eq!(found.effect(), ToolEffect::External, "{name}");
        assert_eq!(found.reversibility(), Reversibility::Irreversible, "{name}");
        assert!(!found.compensates(), "{name}");
    }
}

#[tokio::test]
async fn a_draft_returns_a_token_that_discards_it() {
    let fake = drafted();
    let token = token_of(&fake, "mail_draft", draft_input()).await;
    assert_eq!(token.target().as_str(), "gmail:draft:d1");
    assert_eq!(token.inverse(), &Inverse::Discard);
    assert_eq!(token.post_version(), Some("m1"));
    assert_eq!(token.key(), ctx().effect_key());
    let executed = tool(&fake, "mail_draft")
        .execute_effect(draft_input(), &ctx())
        .await
        .unwrap();
    assert_eq!(executed.output["draft_id"], "d1");
}

#[tokio::test]
async fn an_undo_deletes_the_draft_once() {
    let fake = drafted();
    let token = token_of(&fake, "mail_draft", draft_input()).await;
    fake.reply(
        "GET",
        DRAFT,
        200,
        json!({"id": "d1", "message": {"id": "m1"}}),
    );
    fake.reply("DELETE", DRAFT, 204, Value::Null);
    assert_eq!(
        undo(&fake, "mail_draft", &token).await,
        CompensationStatus::Restored
    );
    let deletes: Vec<_> = calls(&fake)
        .into_iter()
        .filter(|(method, _)| method == "DELETE")
        .collect();
    assert_eq!(deletes, [(String::from("DELETE"), String::from(DRAFT))]);
}

#[tokio::test]
async fn a_gone_draft_is_already_restored_and_a_changed_one_conflicts() {
    let fake = drafted();
    let token = token_of(&fake, "mail_draft", draft_input()).await;
    // No reply for the read: the fake answers 404.
    assert_eq!(
        undo(&fake, "mail_draft", &token).await,
        CompensationStatus::AlreadyRestored
    );
    fake.reply(
        "GET",
        DRAFT,
        200,
        json!({"id": "d1", "message": {"id": "m2"}}),
    );
    assert_eq!(
        undo(&fake, "mail_draft", &token).await,
        CompensationStatus::Conflict
    );
    assert!(
        calls(&fake).iter().all(|(method, _)| method != "DELETE"),
        "an undo deletes no draft that it did not leave"
    );
}

#[tokio::test]
async fn an_undo_without_an_account_asks_for_one() {
    let fake = drafted();
    let token = token_of(&fake, "mail_draft", draft_input()).await;
    *fake.disconnected.lock().unwrap() = true;
    assert_eq!(
        undo(&fake, "mail_draft", &token).await,
        CompensationStatus::NeedsAuthorization
    );
    *fake.disconnected.lock().unwrap() = false;
    fake.reply("GET", DRAFT, 401, json!({"error": {"message": "revoked"}}));
    assert_eq!(
        undo(&fake, "mail_draft", &token).await,
        CompensationStatus::NeedsAuthorization
    );
}

#[tokio::test]
async fn a_failed_read_is_an_error_and_deletes_nothing() {
    let fake = drafted();
    let token = token_of(&fake, "mail_draft", draft_input()).await;
    fake.reply("GET", DRAFT, 500, json!({"error": {"message": "busy"}}));
    let failed = tool(&fake, "mail_draft")
        .compensate(&token, &ctx())
        .await
        .unwrap_err();
    assert!(failed.to_string().contains("500"), "{failed}");
    assert!(calls(&fake).iter().all(|(method, _)| method != "DELETE"));
}

#[tokio::test]
async fn a_token_of_another_tool_or_shape_is_unsupported() {
    let fake = drafted();
    let token = token_of(&fake, "mail_draft", draft_input()).await;
    assert_eq!(
        undo(&fake, "calendar_create", &token).await,
        CompensationStatus::Unsupported
    );
    let odd = UndoToken::new(
        "k",
        TargetRef::new("gmail:draft:../x").unwrap(),
        Inverse::Discard,
    )
    .with_post_version("m1");
    assert_eq!(
        undo(&fake, "mail_draft", &odd).await,
        CompensationStatus::Unsupported
    );
    let bare = UndoToken::new(
        "k",
        TargetRef::new("gmail:draft:d1").unwrap(),
        Inverse::Discard,
    );
    assert_eq!(
        undo(&fake, "mail_draft", &bare).await,
        CompensationStatus::Unsupported
    );
    assert_eq!(fake.seen().len(), 1, "only the draft itself was sent");
}

const EVENT: &str = "/calendar/v3/calendars/primary/events/e1";

fn event_input() -> Value {
    json!({"summary": "Focus", "start": "2026-11-10T09:00:00Z", "end": "2026-11-10T10:00:00Z"})
}

/// A fake Google that created the event `e1` with the etag `"1"`.
fn created() -> Arc<FakeGoogle> {
    let fake = Arc::new(FakeGoogle::default());
    fake.reply(
        "POST",
        "/calendar/v3/calendars/primary/events",
        200,
        json!({"id": "e1", "etag": "\"1\"", "status": "confirmed"}),
    );
    fake
}

#[tokio::test]
async fn an_event_returns_a_token_and_an_undo_deletes_it_quietly() {
    let fake = created();
    let token = token_of(&fake, "calendar_create", event_input()).await;
    assert_eq!(token.target().as_str(), "gcal:event:e1");
    assert_eq!(token.inverse(), &Inverse::Discard);
    assert_eq!(token.post_version(), Some("\"1\""));
    fake.reply(
        "GET",
        EVENT,
        200,
        json!({"id": "e1", "etag": "\"1\"", "status": "confirmed"}),
    );
    fake.reply("DELETE", EVENT, 204, Value::Null);
    assert_eq!(
        undo(&fake, "calendar_create", &token).await,
        CompensationStatus::Restored
    );
    let seen = fake.seen();
    let delete = seen.iter().find(|r| r.method == "DELETE").unwrap();
    assert_eq!(delete.endpoint, EVENT);
    assert_eq!(
        delete.params,
        [(String::from("sendUpdates"), String::from("none"))]
    );
}

#[tokio::test]
async fn a_cancelled_or_missing_event_is_already_restored_and_a_moved_one_conflicts() {
    let fake = created();
    let token = token_of(&fake, "calendar_create", event_input()).await;
    assert_eq!(
        undo(&fake, "calendar_create", &token).await,
        CompensationStatus::AlreadyRestored
    );
    fake.reply(
        "GET",
        EVENT,
        200,
        json!({"id": "e1", "etag": "\"2\"", "status": "cancelled"}),
    );
    assert_eq!(
        undo(&fake, "calendar_create", &token).await,
        CompensationStatus::AlreadyRestored
    );
    fake.reply(
        "GET",
        EVENT,
        200,
        json!({"id": "e1", "etag": "\"2\"", "status": "confirmed"}),
    );
    assert_eq!(
        undo(&fake, "calendar_create", &token).await,
        CompensationStatus::Conflict
    );
    assert!(calls(&fake).iter().all(|(method, _)| method != "DELETE"));
}

#[tokio::test]
async fn a_delete_that_finds_the_target_gone_is_already_restored() {
    let fake = created();
    let token = token_of(&fake, "calendar_create", event_input()).await;
    fake.reply(
        "GET",
        EVENT,
        200,
        json!({"id": "e1", "etag": "\"1\"", "status": "confirmed"}),
    );
    fake.reply("DELETE", EVENT, 410, json!({"error": {"message": "gone"}}));
    assert_eq!(
        undo(&fake, "calendar_create", &token).await,
        CompensationStatus::AlreadyRestored
    );
}
