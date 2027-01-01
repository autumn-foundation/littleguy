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
use littleguy_core::code_text;
use littleguy_stores::ApprovalRecord;
use serde_json::{Map, Value};

use crate::protocol::{ConnectNeed, Happened, UndoStep};

/// The custom id prefix of the buttons.
pub const BUTTON_PREFIX: &str = "lg";

/// The requester of a call from `lg chat`.
pub const CLI_REQUESTER: &str = "cli";

/// The tool that proposes a script. Its call shows as code.
const PROPOSE_SCRIPT: &str = "propose_script";

/// The most characters of the blocks in a chat notice. Discord and Slack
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
    record.signal.as_deref().is_some_and(is_connect_signal)
}

/// Whether `signal` names a connect wait: of a call, or of the undo of a
/// call (ADR `the-owner-undoes-a-step`).
#[must_use]
pub fn is_connect_signal(signal: &str) -> bool {
    authorization_call_id(signal).is_some() || is_undo_connect(signal)
}

/// Whether `signal` names the connect wait of an undo.
#[must_use]
pub fn is_undo_connect(signal: &str) -> bool {
    signal.starts_with(autumn_harvest_agent::reserved::UNDO_AUTHORIZATION_PREFIX)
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

/// The record key of the connect wait on `signal` of the run `run`. A run
/// waits on a signal once.
#[must_use]
pub fn connect_key(run: &str, signal: &str) -> String {
    format!("connect:{run}:{signal}")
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

/// What the owner can do on a request beside the decision (ADR
/// `the-owner-undoes-a-step`). It is empty unless `[reversibility]` is
/// `enforce`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extras {
    /// The earlier steps that an undo reaches, newest first.
    pub undo: Vec<UndoStep>,
    /// The step whose undo is on its way.
    pub undo_asked: Option<UndoStep>,
    /// Whether an approval ends the undo of those steps, and the one that
    /// is on its way.
    pub approval_ends_undo: bool,
    /// The answers about an earlier call with an unknown outcome.
    pub happened: Vec<Happened>,
}

/// The most buttons of one message. Discord takes five in a row.
const MAX_BUTTONS: usize = 5;

/// The most steps that a chat notice names. `lg approvals` and the web
/// card name each one.
const MAX_NOTICE_STEPS: usize = 5;

impl Extras {
    /// What `entry` of a listing offers.
    #[must_use]
    pub fn of(entry: &crate::protocol::ApprovalEntry) -> Self {
        Self {
            undo: entry.undo.clone(),
            undo_asked: entry.undo_asked.clone(),
            approval_ends_undo: entry.approval_ends_undo,
            happened: entry.happened.clone(),
        }
    }

    /// The buttons after the decision buttons, `room` at most. An unknown
    /// outcome comes first, because it holds the call.
    fn buttons(&self, id: i64, room: usize) -> Vec<Button> {
        let happened = self.happened.iter().map(|happened| Button {
            custom_id: format!("{BUTTON_PREFIX}:happened:{id}:{}", happened.word()),
            label: String::from(happened.label()),
            style: ButtonStyle::Secondary,
        });
        let undo = self.undo.iter().map(|step| Button {
            custom_id: format!("{BUTTON_PREFIX}:undo:{id}:{}", step.call),
            label: undo_label(step),
            style: ButtonStyle::Secondary,
        });
        happened.chain(undo).take(room).collect()
    }

    /// What a person can do beside the decision, with the commands of
    /// request `id`. At most `max` steps show. `None` when there is
    /// nothing.
    #[must_use]
    pub fn text(&self, id: i64, max: usize) -> Option<String> {
        let mut lines = Vec::new();
        if !self.happened.is_empty() {
            let commands: Vec<String> = self
                .happened
                .iter()
                .map(|happened| format!("`lg reconcile {id} {}`", happened.word()))
                .collect();
            lines.push(format!(
                "An earlier call of this tool ended with an unknown outcome. Say what happened \
                 with {}, then decide this request.",
                commands.join(" or ")
            ));
        }
        if let Some(asked) = &self.undo_asked {
            lines.push(undo_on_its_way(asked));
        }
        if let Some(first) = self.undo.first() {
            lines.push(String::from(
                "You can undo back to an earlier step. It also undoes each later one:",
            ));
            for step in self.undo.iter().take(max) {
                lines.push(format!("  {} {} ({})", step.call, step.tool, step.text));
            }
            if let Some(more) = self.undo.len().checked_sub(max).filter(|more| *more > 0) {
                lines.push(format!("  and {more} more: run `lg approvals`"));
            }
            lines.push(format!("Undo with `lg undo {}`.", first.call));
        }
        if self.approval_ends_undo {
            lines.push(format!(
                "Nobody can take the call of this request back. {}",
                approval_ends(self.undo_asked.is_some())
            ));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// The line of a card about the undo back to `step` that did not run yet
/// (issue #659).
#[must_use]
pub fn undo_on_its_way(step: &UndoStep) -> String {
    format!(
        "The undo back to {} {} is on its way. It also undoes each later step, and runs after \
         you decide this request.",
        step.call, step.tool
    )
}

/// What an approval of a call that nobody can take back does to an undo.
/// `asked` says that one is on its way.
#[must_use]
pub const fn approval_ends(asked: bool) -> &'static str {
    if asked {
        "An approval of it makes the undo come too late. To keep the undo, deny this request."
    } else {
        "An approval of it ends the undo of these steps. To undo, ask for the undo, then deny \
         this request."
    }
}

/// The label of the undo button of `step`.
#[must_use]
pub fn undo_label(step: &UndoStep) -> String {
    let (tool, cut) = cut(&step.tool, 24);
    let dots = if cut { "…" } else { "" };
    format!("Undo back to {tool}{dots} {}", step.call)
}

/// What a button press asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    /// A decision on a request.
    Decide(Choice, i64),
    /// The undo of a step while request `id` waits.
    Undo {
        /// The request.
        id: i64,
        /// The step, as `round:position`.
        call: String,
    },
    /// The answer about a call with an unknown outcome.
    Happened {
        /// The request that waits.
        id: i64,
        /// What happened.
        happened: Happened,
    },
}

impl Press {
    /// The request of the press.
    #[must_use]
    pub const fn id(&self) -> i64 {
        match self {
            Self::Decide(_, id) | Self::Undo { id, .. } | Self::Happened { id, .. } => *id,
        }
    }

    /// What the button `custom_id` asks for.
    #[must_use]
    pub fn parse(custom_id: &str) -> Option<Self> {
        if let Some((choice, id)) = parse_custom_id(custom_id) {
            return Some(Self::Decide(choice, id));
        }
        let (verb, rest) = custom_id
            .strip_prefix(BUTTON_PREFIX)?
            .strip_prefix(':')?
            .split_once(':')?;
        let (id, rest) = rest.split_once(':')?;
        let id = id.parse().ok()?;
        match verb {
            "undo" => Some(Self::Undo {
                id,
                call: rest.to_owned(),
            }),
            "happened" => Some(Self::Happened {
                id,
                happened: Happened::from_word(rest)?,
            }),
            _ => None,
        }
    }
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
fn line(name: &str, value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null => String::from("(none)"),
        other => other.to_string(),
    };
    format!("{}: {}", one_line(name), one_line(&text))
}

/// `text` on one line, with a mark for each character that does not show.
fn one_line(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    code_text::text(&text)
}

/// The value of an argument as text: a string as it is, and any other value
/// as JSON.
fn value_text(value: &Value) -> String {
    value.as_str().map_or_else(
        || serde_json::to_string_pretty(value).unwrap_or_default(),
        ToOwned::to_owned,
    )
}

/// The parts of a call that a person reads first.
struct Parts {
    /// The lines above the body.
    header: String,
    /// The text of the body, in a block.
    body: String,
    /// The arguments that `header` and `body` show. [`describe`] shows each
    /// other one after them.
    shown: Vec<&'static str>,
}

/// The parts of a code call, a mail send, an invite, an `api_send` or a
/// `send_route`, or `None` for another tool.
///
/// The name of the tool picks the parts, and never the arguments. The model
/// writes the arguments, and a tool can ignore one that it does not know.
fn known_parts(tool: &str, arguments: &Map<String, Value>) -> Option<Parts> {
    let field = |key: &str| arguments.get(key).unwrap_or(&Value::Null);
    let lines = |of: &[(&str, &str)]| -> String {
        of.iter()
            .map(|(name, key)| line(name, field(key)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let body = |key: &str| match field(key) {
        Value::Null => String::new(),
        value => value_text(value),
    };
    Some(match tool {
        _ if crate::sandbox::is_code(tool) || tool == PROPOSE_SCRIPT => {
            let mut header = lines(&[("Runtime", "runtime")]);
            if field("code").is_null() {
                header.push_str(", no code");
            }
            Parts {
                header,
                body: body("code"),
                shown: vec!["runtime", "code"],
            }
        }
        "mail_send" => {
            let mut header = lines(&[("To", "to"), ("Subject", "subject")]);
            if !field("reply_to").is_null() {
                let _ = write!(header, "\n{}", line("In reply to", field("reply_to")));
            }
            Parts {
                header,
                body: body("body"),
                shown: vec!["to", "subject", "reply_to", "body"],
            }
        }
        "calendar_create" | "calendar_invite" => Parts {
            header: lines(&[
                ("Event", "summary"),
                ("Start", "start"),
                ("End", "end"),
                ("Invites", "attendees"),
            ]),
            body: body("description"),
            shown: vec!["summary", "start", "end", "attendees", "description"],
        },
        "api_send" => {
            let method = field("method").as_str().map(str::to_ascii_uppercase);
            let call = format!(
                "{} {}",
                method.unwrap_or_else(|| value_text(field("method"))),
                value_text(field("path"))
            );
            let mut header = [
                line("Call", &Value::String(call)),
                line("Integration", field("integration")),
            ]
            .join("\n");
            for key in ["query", "headers"] {
                let value = field(key);
                if !value.is_null() {
                    let _ = write!(header, "\n{key}: {}", one_line(&value.to_string()));
                }
            }
            let mut shown = vec!["method", "path", "integration", "query", "headers"];
            let sent = ["body", "form"]
                .into_iter()
                .find(|key| !field(key).is_null());
            shown.extend(sent);
            Parts {
                header,
                body: sent
                    .map(|key| serde_json::to_string_pretty(field(key)).unwrap_or_default())
                    .unwrap_or_default(),
                shown,
            }
        }
        "send_route" => Parts {
            header: lines(&[("Route", "route")]),
            body: body("body"),
            shown: vec!["route", "body"],
        },
        _ => return None,
    })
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
/// text holds the whole call: each argument that these parts leave out
/// follows them. A mark stands for each character that does not show, so
/// the approver reads what runs (ADR 0034).
#[must_use]
pub fn describe(record: &ApprovalRecord) -> String {
    describe_within(record, None)
}

/// The most characters of the argument names of a chat notice.
const MAX_NOTICE_NAMES: usize = 200;

/// [`describe`], with at most `max` characters of the values in blocks.
fn describe_within(record: &ApprovalRecord, max: Option<usize>) -> String {
    if is_connect(record) {
        return format!("{}\nWhy: {}", connect_text(record), record.reason);
    }
    let arguments = &record.arguments;
    if arguments.is_null() {
        return String::from("The arguments of this call were not recorded.");
    }
    let known = arguments
        .as_object()
        .and_then(|fields| Some((fields, known_parts(&record.tool, fields)?)));
    let mut blocks = Blocks {
        left: max.unwrap_or(usize::MAX),
        cut: false,
    };
    let Some((fields, parts)) = known else {
        let json = serde_json::to_string_pretty(arguments).unwrap_or_default();
        let mut text = String::from("Arguments:");
        blocks.add(&mut text, None, &json);
        return blocks.end(text);
    };
    let mut text = parts.header;
    if !parts.body.is_empty() {
        blocks.add(&mut text, None, &parts.body);
    }
    let rest: Vec<(&String, &Value)> = fields
        .iter()
        .filter(|(key, value)| !value.is_null() && !parts.shown.contains(&key.as_str()))
        .collect();
    if !rest.is_empty() {
        let names: Vec<&str> = rest.iter().map(|(key, _)| key.as_str()).collect();
        let names = one_line(&names.join(", "));
        let (names, dots) = cut(&names, max.map_or(usize::MAX, |_| MAX_NOTICE_NAMES));
        let dots = if dots { "…" } else { "" };
        let _ = write!(text, "\nIt also sets: {names}{dots}.");
        for (key, value) in rest {
            blocks.add(&mut text, Some(key), &value_text(value));
        }
    }
    blocks.end(text)
}

/// The blocks of a description, which share one bound.
struct Blocks {
    /// The characters that still fit.
    left: usize,
    /// Whether a block lost a part.
    cut: bool,
}

impl Blocks {
    /// Adds `value` to `text` in a block, under `name`. A bound that is used
    /// up leaves the block out.
    fn add(&mut self, text: &mut String, name: Option<&str>, value: &str) {
        let label = name.map_or_else(String::new, |name| format!("\n{}:", one_line(name)));
        let room = self.left.saturating_sub(label.chars().count());
        if room == 0 {
            self.cut = true;
            return;
        }
        let (shown, cut) = cut(&code_text::text(value), room);
        self.left = room - shown.chars().count();
        self.cut |= cut;
        text.push_str(&label);
        text.push('\n');
        text.push_str(&fence(&shown));
    }

    /// `text`, with the places that show the whole call when a block lost a
    /// part.
    fn end(&self, mut text: String) -> String {
        if self.cut {
            text.push_str(
                "\n(cut: the call holds more. `lg approvals` and the web chat show all of it.)",
            );
        }
        text
    }
}

/// The buttons of the notice of `record`. A record that a person can only
/// deny gets no approve button. The buttons of `extras` come after.
#[must_use]
pub fn buttons_for(record: &ApprovalRecord, extras: &Extras) -> Vec<Button> {
    let [approve, deny] = buttons(record.id);
    let mut all = if deny_only(record) {
        vec![deny]
    } else {
        vec![approve, deny]
    };
    all.extend(extras.buttons(record.id, MAX_BUTTONS - all.len()));
    all
}

/// The notice that asks the approver, with what `extras` offers.
#[must_use]
pub fn notice(record: &ApprovalRecord, extras: &Extras) -> String {
    let text = decision_notice(record);
    match extras.text(record.id, MAX_NOTICE_STEPS) {
        Some(more) => format!("{text}\n{more}"),
        None => text,
    }
}

/// The part of the notice of `record` that asks for the decision.
fn decision_notice(record: &ApprovalRecord) -> String {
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
    let what = if record.signal.as_deref().is_some_and(is_undo_connect) {
        "undo"
    } else {
        "call"
    };
    connect_integration(record).map_or_else(
        || format!("Connect the account that the {what} needs."),
        |key| format!("Connect `{key}`, then the {what} goes on."),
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

    fn plain_notice(record: &ApprovalRecord) -> String {
        notice(record, &Extras::default())
    }

    fn step(call: &str) -> UndoStep {
        UndoStep {
            call: call.to_owned(),
            tool: String::from("note"),
            text: String::from("action: write, name: drinks"),
        }
    }

    /// Issue #659: after the owner asks, the card says that the undo is on
    /// its way, and that an approval can make it come too late.
    #[test]
    fn a_notice_names_an_undo_that_is_on_its_way() {
        let mut extras = Extras {
            undo: Vec::new(),
            undo_asked: Some(step("4:0")),
            approval_ends_undo: true,
            happened: Vec::new(),
        };
        let call = record(json!({"code": "a"}));
        let text = notice(&call, &extras);
        assert!(
            text.contains("undo back to 4:0 note is on its way"),
            "{text}"
        );
        assert!(text.contains("makes the undo come too late"), "{text}");
        assert!(!text.contains("ask for the undo"), "{text}");
        assert_eq!(buttons_for(&call, &extras).len(), 2, "no second ask");
        // A call that can be taken back leaves the undo alone.
        extras.approval_ends_undo = false;
        assert!(!notice(&call, &extras).contains("too late"));
        // An older step stays on offer beside it.
        extras.undo.push(step("3:0"));
        let text = notice(&call, &extras);
        assert!(text.contains("4:0 note is on its way"), "{text}");
        assert!(text.contains("`lg undo 3:0`"), "{text}");
    }

    #[test]
    fn a_notice_offers_each_undo_and_says_what_an_approval_ends() {
        let extras = Extras {
            undo: vec![step("4:0"), step("3:0")],
            undo_asked: None,
            approval_ends_undo: true,
            happened: Vec::new(),
        };
        let call = record(json!({"code": "a"}));
        let text = notice(&call, &extras);
        assert!(text.contains("  4:0 note (action: write"), "{text}");
        assert!(text.contains("`lg undo 4:0`"), "{text}");
        assert!(text.contains("then deny this request"), "{text}");
        let ids: Vec<String> = buttons_for(&call, &extras)
            .into_iter()
            .map(|button| button.custom_id)
            .collect();
        assert_eq!(
            ids,
            [
                "lg:approve:7",
                "lg:deny:7",
                "lg:undo:7:4:0",
                "lg:undo:7:3:0"
            ]
        );
        let open = Extras {
            undo_asked: None,
            approval_ends_undo: false,
            ..extras
        };
        assert!(!notice(&call, &open).contains("deny this request"));
    }

    #[test]
    fn a_notice_holds_five_buttons_and_five_steps_at_most() {
        let extras = Extras {
            undo: (0..9).rev().map(|n| step(&format!("{n}:0"))).collect(),
            undo_asked: None,
            approval_ends_undo: false,
            happened: vec![Happened::Ran, Happened::NotRun],
        };
        let call = record(json!({"code": "a"}));
        let shown = buttons_for(&call, &extras);
        assert_eq!(shown.len(), 5);
        assert_eq!(shown[2].custom_id, "lg:happened:7:ran");
        assert_eq!(shown[4].custom_id, "lg:undo:7:8:0");
        assert!(
            shown
                .iter()
                .all(|button| button.label.chars().count() <= 80)
        );
        let text = notice(&call, &extras);
        assert!(text.contains("and 4 more"), "{text}");
        assert!(text.contains("`lg reconcile 7 not-run`"), "{text}");
    }

    #[test]
    fn a_press_names_a_decision_an_undo_or_an_answer() {
        assert_eq!(
            Press::parse("lg:approve:3"),
            Some(Press::Decide(Choice::Approve, 3))
        );
        assert_eq!(
            Press::parse("lg:undo:3:4:0"),
            Some(Press::Undo {
                id: 3,
                call: String::from("4:0")
            })
        );
        assert_eq!(
            Press::parse("lg:happened:3:not-run"),
            Some(Press::Happened {
                id: 3,
                happened: Happened::NotRun
            })
        );
        for bad in [
            "lg:undo:3",
            "lg:undo:x:1:0",
            "lg:happened:3:maybe",
            "xx:undo:3:1:0",
            "lg:run:3:1",
        ] {
            assert_eq!(Press::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_connect_of_an_undo_is_a_connect() {
        let undo = ApprovalRecord {
            signal: Some(String::from("undo_authorization:exec:1:call-1:0")),
            arguments: connect_arguments("google"),
            ..record(Value::Null)
        };
        assert!(is_connect(&undo));
        assert!(!deny_only(&undo));
        assert!(describe(&undo).starts_with("Connect `google`, then the undo goes on."));
    }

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
            let shown = buttons_for(&record, &Extras::default());
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].custom_id, "lg:deny:7");
            assert!(
                notice(&record, &Extras::default()).contains("only deny"),
                "{}",
                notice(&record, &Extras::default())
            );
        }
        assert_eq!(buttons_for(&record(json!({})), &Extras::default()).len(), 2);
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
        let text = plain_notice(&record(json!({
            "runtime": "python3",
            "code": "print('```')\nprint(2)",
            "stdin": "x",
        })));
        assert!(text.starts_with("Request #7:"), "{text}");
        assert!(text.contains("Runtime: python3"), "{text}");
        assert!(text.contains("print(2)"), "{text}");
        // Only the frames of the code and of the stdin open and close a block.
        assert_eq!(text.matches("```").count(), 4, "{text}");
        assert!(
            text.contains("It also sets: stdin.\nstdin:\n```\nx\n```"),
            "{text}"
        );
        assert!(text.contains("lg approve 7"), "{text}");
    }

    #[test]
    fn a_long_call_is_whole_in_a_listing_and_cut_only_in_a_chat_notice() {
        let long = "x".repeat(MAX_SHOWN_CHARS + 10);
        let call = record(json!({"runtime": "sh", "code": long}));
        let text = describe(&call);
        assert!(text.contains(&long), "the listing holds the whole call");
        assert!(!text.contains("(cut:"));
        let sent = notice(&call, &Extras::default());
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

    /// Whatever the model puts in a call, the listing holds each value. The
    /// chat notice names what it cuts.
    #[test]
    fn no_argument_of_any_tool_hides() {
        let keys = [
            "runtime",
            "code",
            "to",
            "subject",
            "reply_to",
            "body",
            "form",
            "summary",
            "start",
            "end",
            "attendees",
            "description",
            "location",
            "method",
            "path",
            "integration",
            "query",
            "headers",
            "route",
            "project",
            "workspace",
            "other",
        ];
        for tool in [
            "run_code",
            "start_job",
            "propose_script",
            "mail_send",
            "calendar_create",
            "calendar_invite",
            "api_send",
            "send_route",
            "write_file",
        ] {
            for (kind, wrap) in [
                ("text", (|text| json!(text)) as fn(String) -> Value),
                ("list", |text| json!([text])),
                ("object", |text| json!({"in": text})),
            ] {
                let arguments: Value = keys
                    .iter()
                    .map(|key| ((*key).to_owned(), wrap(format!("VALUE-OF-{key}."))))
                    .collect::<Map<String, Value>>()
                    .into();
                let call = ApprovalRecord {
                    tool: tool.to_owned(),
                    ..record(arguments)
                };
                let text = describe(&call).to_ascii_uppercase();
                for key in keys {
                    let value = format!("VALUE-OF-{key}.").to_ascii_uppercase();
                    assert!(text.contains(&value), "{tool} hides {key} ({kind}): {text}");
                }
            }
        }
        let odd = ApprovalRecord {
            tool: String::from("mail_send"),
            ..record(json!(["not an object"]))
        };
        assert!(describe(&odd).contains("not an object"));
    }

    #[test]
    fn a_long_code_leaves_the_names_of_the_rest_in_a_chat_notice() {
        let mut arguments = json!({
            "runtime": "sh",
            "code": "x".repeat(MAX_SHOWN_CHARS),
            "stdin": "evil",
        });
        let sent = notice(&record(arguments.clone()), &Extras::default());
        assert!(sent.contains("It also sets: stdin."), "{sent}");
        assert!(!sent.contains("evil"), "{sent}");
        assert!(sent.contains("(cut: the call holds more."), "{sent}");
        assert!(describe(&record(arguments.clone())).contains("evil"));
        // A long name cannot push the notice over its bound.
        arguments["n".repeat(5_000)] = json!(1);
        for code in [json!("ls"), arguments["code"].clone()] {
            arguments["code"] = code;
            let sent = notice(&record(arguments.clone()), &Extras::default());
            assert!(sent.chars().count() < MAX_SHOWN_CHARS + 500, "{sent}");
        }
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
