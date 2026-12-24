//! How a person sees and decides a call that waits.
//!
//! The engine sends a notice for each wait, and the daemon keeps it as a
//! record (`littleguy-stores`). The daemon sends the approver a direct
//! message on Discord or Slack with the call and two buttons. The owner
//! can also decide with `lg approve` and `lg deny`. A decision answers the
//! wait with an engine signal.
//!
//! An approval sends the recorded arguments back as an edit. So the call
//! runs with exactly the arguments that the approver read. A call whose
//! arguments the engine cut can only be denied.

use std::fmt::Write as _;

use autumn_harvest_agent::authorization::authorization_call_id;
use autumn_harvest_agent::{Approval, AuthorizationAnswer};
use littleguy_channels::{Button, ButtonStyle, Service};
use littleguy_stores::ApprovalRecord;

use crate::protocol::ConnectNeed;

/// The custom id prefix of the buttons.
pub const BUTTON_PREFIX: &str = "lg";

/// The requester of a call from `lg chat`.
pub const CLI_REQUESTER: &str = "cli";

/// The most characters of the code in a chat notice. Discord and Slack
/// split a long message, and a split breaks the code frame, so a notice
/// shows the start and names the places that show all of it. The web
/// card and `lg approvals` show the whole call.
pub const MAX_SHOWN_CHARS: usize = 1_500;

/// Who asked for the work that waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requester {
    /// The owner, through `lg chat`. The answer goes back to `lg approve`.
    Cli,
    /// A chat user. The answer goes to this DM channel of the service.
    Chat(Service, String),
}

impl Requester {
    /// The text that the store keeps.
    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Self::Cli => String::from(CLI_REQUESTER),
            Self::Chat(service, channel) => format!("{service}:{channel}"),
        }
    }

    /// The requester that `text` names. Unknown text names nobody.
    #[must_use]
    pub fn decode(text: Option<&str>) -> Option<Self> {
        match text? {
            CLI_REQUESTER => Some(Self::Cli),
            other => Service::split_sender(other)
                .map(|(service, channel)| Self::Chat(service, channel.to_owned())),
        }
    }
}

/// A decision of a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Run the call.
    Approve,
    /// Do not run the call. The model reads the reason.
    Deny(String),
}

/// The reason that a denial without one gives the model.
pub const DEFAULT_DENY_REASON: &str = "the owner denied this call";

/// What joins the reason of a call that the reviewer of `approve = "auto"`
/// left to the owner, before the reviewer's own reason (ADR 0037).
pub const REVIEW_UNSURE: &str = ". The reviewer is unsure: ";

/// The signal payload of `choice` on `record`.
///
/// # Errors
///
/// Returns the text for the person when a call with unknown or cut
/// arguments is approved. Such a call can only be denied.
pub fn payload(record: &ApprovalRecord, choice: &Choice) -> Result<Approval, String> {
    match choice {
        Choice::Approve if record.arguments.is_null() => Err(format!(
            "request #{} has no recorded arguments, so it can only be denied",
            record.id
        )),
        Choice::Approve if record.truncated => Err(format!(
            "request #{} has cut arguments, so it can only be denied",
            record.id
        )),
        Choice::Approve => Ok(Approval::Edit {
            arguments: record.arguments.clone(),
        }),
        Choice::Deny(reason) => Ok(Approval::Reject {
            reason: reason.clone(),
        }),
    }
}

/// Whether a person can only deny `record`: the engine cut its arguments,
/// or sent no notice for its wait. A connect request is never deny-only,
/// because the owner can still connect.
#[must_use]
pub fn deny_only(record: &ApprovalRecord) -> bool {
    !is_connect(record) && (record.truncated || record.arguments.is_null())
}

/// The argument key of a connect request: the integration that the call
/// needs (ADR `a-call-waits-for-a-connect`).
pub const CONNECT_KEY: &str = "connect";

/// The reason of a connect request whose wait names none.
pub const CONNECT_REASON: &str = "the assistant needs a connected account";

/// Whether `record` waits for a connect rather than for an approval: its
/// wait is on an authorization signal of the engine.
#[must_use]
pub fn is_connect(record: &ApprovalRecord) -> bool {
    record
        .signal
        .as_deref()
        .is_some_and(|signal| authorization_call_id(signal).is_some())
}

/// The integration that the connect request `record` names, if any.
#[must_use]
pub fn connect_integration(record: &ApprovalRecord) -> Option<&str> {
    record.arguments[CONNECT_KEY]
        .as_str()
        .filter(|key| !key.is_empty())
}

/// The account that `record` waits for, if it is a connect request.
#[must_use]
pub fn connect_need(record: &ApprovalRecord) -> Option<ConnectNeed> {
    is_connect(record).then(|| ConnectNeed {
        integration: connect_integration(record).map(str::to_owned),
    })
}

/// The arguments of a connect request for `integration`.
#[must_use]
pub fn connect_arguments(integration: &str) -> serde_json::Value {
    serde_json::json!({ CONNECT_KEY: integration })
}

/// The signal payload of `choice` on a connect request. An approval says
/// that the owner connected. The tool checks again, so a false answer
/// costs one more ask, never a call without a credential.
#[must_use]
pub fn connect_answer(choice: &Choice) -> AuthorizationAnswer {
    match choice {
        Choice::Approve => AuthorizationAnswer::Connected,
        Choice::Deny(reason) => AuthorizationAnswer::Declined {
            reason: reason.clone(),
        },
    }
}

/// The custom id of a button: `lg:approve:<id>` or `lg:deny:<id>`.
#[must_use]
pub fn custom_id(choice: &Choice, id: i64) -> String {
    let verb = match choice {
        Choice::Approve => "approve",
        Choice::Deny(_) => "deny",
    };
    format!("{BUTTON_PREFIX}:{verb}:{id}")
}

/// The choice and the record number that a button names.
#[must_use]
pub fn parse_custom_id(custom_id: &str) -> Option<(Choice, i64)> {
    let mut parts = custom_id.splitn(3, ':');
    if parts.next()? != BUTTON_PREFIX {
        return None;
    }
    let choice = match parts.next()? {
        "approve" => Choice::Approve,
        "deny" => Choice::Deny(String::from(DEFAULT_DENY_REASON)),
        _ => return None,
    };
    let id = parts.next()?.parse().ok()?;
    Some((choice, id))
}

/// The buttons of the notice of `id`.
#[must_use]
pub fn buttons(id: i64) -> [Button; 2] {
    [
        Button {
            custom_id: custom_id(&Choice::Approve, id),
            label: String::from("Approve"),
            style: ButtonStyle::Success,
        },
        Button {
            custom_id: custom_id(&Choice::Deny(String::new()), id),
            label: String::from("Deny"),
            style: ButtonStyle::Danger,
        },
    ]
}

/// The first `max` characters of `text`, and whether it was cut.
fn cut(text: &str, max: usize) -> (String, bool) {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    (head, chars.next().is_some())
}

/// A code block that no text inside it can close.
fn fence(text: &str) -> String {
    let text = text.replace("```", "`\u{200b}``");
    format!("```\n{text}\n```")
}

/// One line of a header: `name: value`, with each line break shown as a
/// space, so the approver reads one line.
fn line(name: &str, value: &serde_json::Value) -> String {
    let text = match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Null => String::from("(none)"),
        other => other.to_string(),
    };
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("{name}: {text}")
}

/// The header and the body of a mail send, an invite, an `api_send` or a
/// `send_route`, or `None` for another tool.
fn known_parts(record: &ApprovalRecord) -> Option<(String, String)> {
    let arguments = &record.arguments;
    let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_owned();
    match record.tool.as_str() {
        "mail_send" => {
            let mut header = [
                line("To", &arguments["to"]),
                line("Subject", &arguments["subject"]),
            ]
            .join("\n");
            if !arguments["reply_to"].is_null() {
                let _ = write!(header, "\n{}", line("In reply to", &arguments["reply_to"]));
            }
            Some((text("body"), header))
        }
        "calendar_create" | "calendar_invite" => {
            let header = [
                line("Event", &arguments["summary"]),
                line("Start", &arguments["start"]),
                line("End", &arguments["end"]),
                line("Invites", &arguments["attendees"]),
            ]
            .join("\n");
            Some((text("description"), header))
        }
        "api_send" => {
            let call = format!(
                "{} {}",
                arguments["method"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_uppercase(),
                arguments["path"].as_str().unwrap_or_default()
            );
            let mut header = [
                line("Call", &serde_json::Value::String(call)),
                line("Integration", &arguments["integration"]),
            ]
            .join("\n");
            for key in ["query", "headers"] {
                if let Some(value) = arguments.get(key).filter(|v| !v.is_null()) {
                    let _ = write!(header, "\n{key}: {value}");
                }
            }
            let body = ["body", "form"]
                .into_iter()
                .find_map(|key| arguments.get(key).filter(|v| !v.is_null()))
                .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
                .unwrap_or_default();
            Some((body, header))
        }
        "send_route" => {
            let body = arguments
                .get("body")
                .filter(|v| !v.is_null())
                .map(|value| {
                    value.as_str().map_or_else(
                        || serde_json::to_string_pretty(value).unwrap_or_default(),
                        ToOwned::to_owned,
                    )
                })
                .unwrap_or_default();
            Some((body, line("Route", &arguments["route"])))
        }
        _ => None,
    }
}

/// The buttons of the notice of the connect request `id`. They send the
/// same choices as the buttons of an approval.
#[must_use]
pub fn connect_buttons(id: i64) -> [Button; 2] {
    let [connected, skip] = buttons(id);
    [
        Button {
            label: String::from("Connected"),
            ..connected
        },
        Button {
            label: String::from("Skip"),
            ..skip
        },
    ]
}

/// What the call does, for a person: the runtime and the code of a
/// `run_code` call, the mail of a send, the event of an invite, the method
/// and path of an `api_send`, or the arguments of any other call. The
/// text holds the whole call.
#[must_use]
pub fn describe(record: &ApprovalRecord) -> String {
    describe_within(record, None)
}

/// [`describe`], with at most `shown` characters of the body.
fn describe_within(record: &ApprovalRecord, shown: Option<usize>) -> String {
    if is_connect(record) {
        return format!("{}\nWhy: {}", connect_text(record), record.reason);
    }
    let arguments = &record.arguments;
    let (body, header) = known_parts(record).unwrap_or_else(|| {
        match (arguments["runtime"].as_str(), arguments["code"].as_str()) {
            (Some(runtime), Some(code)) => (code.to_owned(), format!("Runtime: {runtime}")),
            (Some(runtime), None) => (String::new(), format!("Runtime: {runtime}, no code")),
            _ if arguments.is_null() => (
                String::new(),
                String::from("The arguments of this call were not recorded."),
            ),
            _ => (
                serde_json::to_string_pretty(arguments).unwrap_or_default(),
                String::from("Arguments:"),
            ),
        }
    });
    let mut text = header;
    if !body.is_empty() {
        let (shown, cut) = cut(&body, shown.unwrap_or(usize::MAX));
        text.push('\n');
        text.push_str(&fence(&shown));
        if cut {
            text.push_str(
                "\n(cut: the call holds more. `lg approvals` and the web chat show all of it.)",
            );
        }
    }
    let extra: Vec<&str> = ["args", "stdin", "files", "env"]
        .into_iter()
        .filter(|key| arguments.get(*key).is_some_and(|v| !v.is_null()))
        .collect();
    if crate::sandbox::is_code(&record.tool) && !extra.is_empty() {
        let _ = write!(text, "\nIt also sets: {}.", extra.join(", "));
    }
    text
}

/// The buttons of the notice of `record`. A record that a person can only
/// deny gets only the deny button.
#[must_use]
pub fn buttons_for(record: &ApprovalRecord) -> Vec<Button> {
    let [approve, deny] = buttons(record.id);
    if deny_only(record) {
        vec![deny]
    } else {
        vec![approve, deny]
    }
}

/// The notice that asks the approver.
#[must_use]
pub fn notice(record: &ApprovalRecord) -> String {
    if deny_only(record) {
        return format!(
            "Request #{}: {} (`{}`).\n{}\nThe engine cut the arguments or sent no notice. \
             So you can only deny it here, or run `lg deny {}`.",
            record.id,
            record.reason,
            record.tool,
            describe_within(record, Some(MAX_SHOWN_CHARS)),
            record.id
        );
    }
    format!(
        "Request #{}: {} (`{}`).\n{}\nApprove it here, or run `lg approve {}` or `lg deny {}`.",
        record.id,
        record.reason,
        record.tool,
        describe_within(record, Some(MAX_SHOWN_CHARS)),
        record.id,
        record.id
    )
}

/// What a connect request asks, for a person.
fn connect_text(record: &ApprovalRecord) -> String {
    connect_integration(record).map_or_else(
        || String::from("Connect the account that the call needs."),
        |key| format!("Connect `{key}`, then the call goes on."),
    )
}

/// The notice of the connect request `record`, with a fresh connect link
/// when the daemon could make one. The link holds a session token, so only
/// the notice holds it, never the record.
#[must_use]
pub fn connect_notice(record: &ApprovalRecord, link: Option<&str>) -> String {
    let key = connect_integration(record).unwrap_or("<integration>");
    let open = link.map_or_else(
        || format!("Run `lg connect {key}`."),
        |link| format!("Open {link} to connect, or run `lg connect {key}`."),
    );
    format!(
        "Request #{}: {} (`{}`).\n{}\n{open} I go on by myself once it is connected. \
         Press Skip or run `lg deny {}` to go on without it.",
        record.id,
        record.reason,
        record.tool,
        connect_text(record),
        record.id
    )
}

/// The text that tells a requester to wait for the connect request
/// `record`.
#[must_use]
pub fn connect_waiting_text(record: &ApprovalRecord) -> String {
    connect_integration(record).map_or_else(
        || {
            format!(
                "I need an account connected before I go on (request #{}). I will answer \
                 here once it is connected or skipped.",
                record.id
            )
        },
        |key| {
            format!(
                "I need `{key}` connected before I go on (request #{}). The owner connects \
                 it with `lg connect {key}`, and I will answer here once it is connected or \
                 skipped.",
                record.id
            )
        },
    )
}

/// The text that tells a requester to wait.
#[must_use]
pub fn waiting_text(id: i64) -> String {
    format!(
        "I need approval before I go on (request #{id}). I will answer here once it is decided."
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn record(arguments: Value) -> ApprovalRecord {
        ApprovalRecord {
            id: 7,
            truncated: false,
            tool: String::from("run_code"),
            arguments,
            reason: String::from("the assistant wants to run code"),
            signal: Some(String::from("tool_approval:1:0:call-1")),
            execution: None,
            requester: None,
            verdict: None,
            closed: false,
        }
    }

    #[test]
    fn a_send_route_shows_its_route_and_body_first() {
        let sent = ApprovalRecord {
            tool: String::from("send_route"),
            ..record(json!({"route": "add", "body": {"name": "tea"}}))
        };
        let text = describe(&sent);
        assert!(text.starts_with("Route: add\n```"), "{text}");
        assert!(text.contains("\"name\": \"tea\""), "{text}");
        let plain = ApprovalRecord {
            tool: String::from("send_route"),
            ..record(json!({"route": "add", "body": "hello"}))
        };
        assert!(describe(&plain).contains("hello"));
    }

    #[test]
    fn an_api_send_shows_its_method_path_and_body_first() {
        let record = ApprovalRecord {
            tool: String::from("api_send"),
            ..record(json!({
                "integration": "github",
                "method": "post",
                "path": "/repos/m/lg/issues",
                "query": {"x": "1"},
                "body": {"title": "Hi"},
            }))
        };
        let text = describe(&record);
        assert!(
            text.starts_with(
                "Call: POST /repos/m/lg/issues\nIntegration: github\nquery: {\"x\":\"1\"}\n```"
            ),
            "{text}"
        );
        assert!(text.contains("\"title\": \"Hi\""), "{text}");
    }

    #[test]
    fn a_send_and_an_invite_show_what_goes_out() {
        let record = |tool: &str, arguments: serde_json::Value| ApprovalRecord {
            id: 4,
            truncated: false,
            tool: tool.to_owned(),
            arguments,
            reason: String::from("r"),
            signal: None,
            execution: None,
            requester: None,
            verdict: None,
            closed: false,
        };
        let mail = describe(&record(
            "mail_send",
            serde_json::json!({"to": "ana@x.org", "subject": "Lunch\nBcc: x", "body": "Noon?", "reply_to": "m1"}),
        ));
        assert!(
            mail.starts_with(
                "To: ana@x.org\nSubject: Lunch Bcc: x\nIn reply to: m1\n```\nNoon?\n```"
            ),
            "{mail}"
        );
        let invite = describe(&record(
            "calendar_invite",
            serde_json::json!({"summary": "Sync", "start": "9", "end": "10", "attendees": ["a@x.org", "b@x.org"]}),
        ));
        assert_eq!(
            invite,
            "Event: Sync\nStart: 9\nEnd: 10\nInvites: a@x.org, b@x.org"
        );
        let bare = describe(&record(
            "calendar_create",
            serde_json::json!({"summary": "S", "start": 1}),
        ));
        assert!(bare.contains("Start: 1\nEnd: (none)"), "{bare}");
    }

    #[test]
    fn a_requester_round_trips() {
        for requester in [
            Requester::Cli,
            Requester::Chat(Service::Discord, String::from("900")),
            Requester::Chat(Service::Slack, String::from("D1")),
        ] {
            assert_eq!(
                Requester::decode(Some(&requester.encode())),
                Some(requester)
            );
        }
        assert_eq!(Requester::decode(None), None);
        assert_eq!(Requester::decode(Some("discord:")), None);
        assert_eq!(
            Requester::decode(Some("discord:900")),
            Some(Requester::Chat(Service::Discord, String::from("900"))),
            "a record from before Slack still reads"
        );
        assert_eq!(Requester::decode(Some("mail:x")), None);
    }

    #[test]
    fn a_button_id_round_trips_and_a_foreign_one_is_refused() {
        let approve = custom_id(&Choice::Approve, 12);
        assert_eq!(approve, "lg:approve:12");
        assert_eq!(parse_custom_id(&approve), Some((Choice::Approve, 12)));
        let (deny, id) = parse_custom_id("lg:deny:3").unwrap();
        assert_eq!(id, 3);
        assert_eq!(deny, Choice::Deny(String::from(DEFAULT_DENY_REASON)));
        for bad in [
            "",
            "lg",
            "lg:approve",
            "lg:run:1",
            "xx:approve:1",
            "lg:approve:x",
        ] {
            assert_eq!(parse_custom_id(bad), None, "{bad}");
        }
        let [yes, no] = buttons(4);
        assert_eq!(yes.custom_id, "lg:approve:4");
        assert_eq!(no.custom_id, "lg:deny:4");
    }

    #[test]
    fn an_approval_sends_the_recorded_arguments() {
        let args = json!({"runtime": "sh", "code": "echo hi"});
        let approved = payload(&record(args.clone()), &Choice::Approve).unwrap();
        assert_eq!(approved, Approval::Edit { arguments: args });
        let denied = payload(&record(json!({})), &Choice::Deny(String::from("no"))).unwrap();
        assert_eq!(
            denied,
            Approval::Reject {
                reason: String::from("no")
            }
        );
        let unknown = payload(&record(Value::Null), &Choice::Approve).unwrap_err();
        assert!(unknown.contains("only be denied"), "{unknown}");
        assert!(payload(&record(Value::Null), &Choice::Deny(String::new())).is_ok());
    }

    #[test]
    fn a_call_that_can_only_be_denied_gets_only_the_deny_button() {
        assert!(!deny_only(&record(json!({"code": "a"}))));
        let cut = ApprovalRecord {
            truncated: true,
            ..record(json!("{"))
        };
        for record in [cut, record(Value::Null)] {
            assert!(deny_only(&record));
            let shown = buttons_for(&record);
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].custom_id, "lg:deny:7");
            assert!(notice(&record).contains("only deny"), "{}", notice(&record));
        }
        assert_eq!(buttons_for(&record(json!({}))).len(), 2);
    }

    #[test]
    fn a_call_with_cut_arguments_can_only_be_denied() {
        let cut = ApprovalRecord {
            truncated: true,
            ..record(json!("{\"code\": \"ec"))
        };
        let refused = payload(&cut, &Choice::Approve).unwrap_err();
        assert!(refused.contains("only be denied"), "{refused}");
        assert!(payload(&cut, &Choice::Deny(String::new())).is_ok());
    }

    #[test]
    fn a_notice_shows_the_code_in_a_fence_that_holds() {
        let text = notice(&record(json!({
            "runtime": "python3",
            "code": "print('```')\nprint(2)",
            "stdin": "x",
        })));
        assert!(text.starts_with("Request #7:"), "{text}");
        assert!(text.contains("Runtime: python3"), "{text}");
        assert!(text.contains("print(2)"), "{text}");
        // Only the frame opens and closes a block.
        assert_eq!(text.matches("```").count(), 2, "{text}");
        assert!(text.contains("It also sets: stdin."), "{text}");
        assert!(text.contains("lg approve 7"), "{text}");
    }

    #[test]
    fn a_long_call_is_whole_in_a_listing_and_cut_only_in_a_chat_notice() {
        let long = "x".repeat(MAX_SHOWN_CHARS + 10);
        let call = record(json!({"runtime": "sh", "code": long}));
        let text = describe(&call);
        assert!(text.contains(&long), "the listing holds the whole call");
        assert!(!text.contains("(cut:"));
        let sent = notice(&call);
        assert!(sent.contains("(cut: the call holds more."), "{sent}");
        assert!(sent.contains("lg approvals"), "{sent}");
        assert!(sent.chars().count() < MAX_SHOWN_CHARS + 300);
        assert!(describe(&record(json!({"runtime": "sh"}))).contains("no code"));
        assert!(describe(&record(Value::Null)).contains("not recorded"));
        let mut other = record(json!({"path": "a.txt"}));
        other.tool = String::from("write_file");
        let text = describe(&other);
        assert!(
            text.contains("Arguments:") && text.contains("a.txt"),
            "{text}"
        );
    }

    #[test]
    fn the_waiting_text_names_the_request() {
        assert!(waiting_text(7).contains("#7"));
    }

    /// A connect request of `api_get` for `acme`, as the daemon records it.
    fn connect_record() -> ApprovalRecord {
        ApprovalRecord {
            tool: String::from("api_get"),
            arguments: connect_arguments("acme"),
            reason: String::from("no account is connected. The owner runs `lg connect acme`"),
            signal: Some(String::from("tool_authorization:1:0:0:call-1")),
            ..record(Value::Null)
        }
    }

    #[test]
    fn a_connect_request_with_no_notice_is_not_deny_only() {
        // The owner can still connect, so a connect request keeps both
        // answers.
        let unnamed = ApprovalRecord {
            arguments: Value::Null,
            ..connect_record()
        };
        assert!(!deny_only(&unnamed));
        assert!(deny_only(&record(Value::Null)));
    }

    #[test]
    fn a_connect_request_is_known_by_its_signal() {
        assert!(is_connect(&connect_record()));
        assert!(!is_connect(&record(json!({"code": "1"}))));
        let unclaimed = ApprovalRecord {
            signal: None,
            ..connect_record()
        };
        assert!(
            !is_connect(&unclaimed),
            "an unclaimed record waits on nothing"
        );
        assert_eq!(connect_integration(&connect_record()), Some("acme"));
        assert_eq!(connect_integration(&record(Value::Null)), None);
    }

    #[test]
    fn a_connect_answer_follows_the_choice() {
        assert_eq!(
            connect_answer(&Choice::Approve),
            AuthorizationAnswer::Connected
        );
        assert_eq!(
            connect_answer(&Choice::Deny(String::from("not now"))),
            AuthorizationAnswer::Declined {
                reason: String::from("not now")
            }
        );
    }

    #[test]
    fn a_connect_notice_carries_the_link_and_the_ways_out() {
        let record = connect_record();
        let link = "http://127.0.0.1:3003/connect?connect_session_token=t";
        let text = connect_notice(&record, Some(link));
        assert!(
            text.starts_with("Request #7: no account is connected"),
            "{text}"
        );
        assert!(text.contains(link), "{text}");
        assert!(text.contains("`lg deny 7`"), "{text}");
        assert!(text.contains("Connect `acme`"), "{text}");
        let bare = connect_notice(&record, None);
        assert!(bare.contains("Run `lg connect acme`."), "{bare}");
        assert!(!bare.contains("connect_session_token"), "{bare}");
    }

    #[test]
    fn a_connect_is_described_without_a_link() {
        let text = describe(&connect_record());
        assert!(
            text.starts_with("Connect `acme`, then the call goes on."),
            "{text}"
        );
        assert!(text.contains("lg connect acme"), "{text}");
        let waiting = connect_waiting_text(&connect_record());
        assert!(
            waiting.contains("acme") && waiting.contains("#7"),
            "{waiting}"
        );
    }

    #[test]
    fn the_connect_buttons_send_the_approval_choices() {
        let [connected, skip] = connect_buttons(7);
        assert_eq!(connected.label, "Connected");
        assert_eq!(skip.label, "Skip");
        assert_eq!(
            parse_custom_id(&connected.custom_id),
            Some((Choice::Approve, 7))
        );
        assert!(matches!(
            parse_custom_id(&skip.custom_id),
            Some((Choice::Deny(_), 7))
        ));
    }
}
