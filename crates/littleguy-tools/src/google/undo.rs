//! A draft and an event take back their own write (ADR
//! `a-draft-and-an-event-take-back-their-own-write`).
//!
//! `execute_effect` of `mail_draft` and `calendar_create` returns a token
//! with `Inverse::Discard`. Its target names the draft or the event, and
//! its post version is the version that the write left: the message id of
//! the draft, or the etag of the event. The compensation reads the target,
//! and deletes it only while it is live at that version
//! ([`littleguy_core::discard_undo`]). An event goes with
//! `sendUpdates=none`, so nobody hears of it.

use autumn_harvest_agent::reversibility::{
    CompensationStatus, Executed, Inverse, TargetRef, UndoToken,
};
use autumn_harvest_agent::{AgentError, ErrorKind, ToolContext};
use littleguy_core::discard_undo::{self, Answer, Step};
use littleguy_core::grant_reach::Reach;
use serde_json::{Value, json};

use super::{ApiRequest, CALENDAR, GMAIL, GoogleTool, Kind, gmail_id, refuse};

/// The prefix of the target of a draft.
const DRAFT: &str = "gmail:draft:";

/// The prefix of the target of an event.
const EVENT: &str = "gcal:event:";

/// The longest event id that a target holds. Google allows 1024 bytes,
/// and a target holds 512 with its prefix.
const EVENT_ID_BYTES: usize = 480;

/// Whether `id` is an event id: ASCII letters, digits and `_` only. So it
/// never leaves its path.
fn event_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= EVENT_ID_BYTES
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether `id` is a Gmail id.
fn draft_id(id: &str) -> bool {
    gmail_id(&json!({ "id": id }), "id").is_ok()
}

/// The answer of a call, or the status of the undo when it ends there.
enum Read {
    /// A 2xx answer with its body.
    Found(Value),
    /// The undo ends with this status.
    Ends(CompensationStatus),
}

impl GoogleTool {
    /// Whether this tool takes back its own write.
    pub(super) const fn takes_back(&self) -> bool {
        matches!(self.kind, Kind::MailDraft | Kind::CalendarCreate)
    }

    /// Runs one call, and returns its undo token when the tool takes back
    /// its write and Google named what it made.
    pub(super) async fn effect_of(
        &self,
        input: Value,
        ctx: &ToolContext,
    ) -> Result<Executed, AgentError> {
        let reach = self.reach(ctx);
        let (answer, made, target, version) = match self.kind {
            Kind::MailDraft => {
                let (answer, saved) = self.draft(reach, &input).await?;
                (answer, saved, DRAFT, "/message/id")
            }
            Kind::CalendarCreate => {
                let (answer, created) = self.create(reach, &input, false).await?;
                (answer, created, EVENT, "/etag")
            }
            _ => return self.run(reach, &input).await.map(Executed::new),
        };
        let id = made["id"].as_str().unwrap_or_default();
        let fits = if target == DRAFT {
            draft_id(id)
        } else {
            event_id(id)
        };
        let target = TargetRef::new(format!("{target}{id}"))
            .ok()
            .filter(|_| fits);
        let (Some(target), Some(post)) = (target, made.pointer(version).and_then(Value::as_str))
        else {
            // Google named nothing to delete, so the call keeps no token.
            return Ok(Executed::new(answer));
        };
        let mut token =
            UndoToken::new(ctx.effect_key(), target, Inverse::Discard).with_post_version(post);
        if let Some(until) = ctx.undo_deadline {
            token = token.with_valid_until(until);
        }
        Ok(Executed::new(answer).with_undo(token))
    }

    /// The undo of the write that `token` names.
    pub(super) async fn undo(
        &self,
        reach: Reach,
        token: &UndoToken,
    ) -> Result<CompensationStatus, AgentError> {
        let target = token.target().as_str();
        let found = match self.kind {
            Kind::MailDraft => target
                .strip_prefix(DRAFT)
                .filter(|id| draft_id(id))
                .map(|id| format!("{GMAIL}/drafts/{id}")),
            Kind::CalendarCreate => target
                .strip_prefix(EVENT)
                .filter(|id| event_id(id))
                .map(|id| format!("{CALENDAR}/events/{id}")),
            _ => None,
        };
        let (Some(endpoint), Some(post), Inverse::Discard) =
            (found, token.post_version(), token.inverse())
        else {
            return Ok(CompensationStatus::Unsupported);
        };
        let read = if self.kind == Kind::MailDraft {
            ApiRequest::new("GET", endpoint.clone()).param("format", "minimal")
        } else {
            ApiRequest::new("GET", endpoint.clone())
        };
        let now = match self.ask(reach, read).await? {
            Read::Found(now) => now,
            Read::Ends(status) => return Ok(status),
        };
        let (live, version) = if self.kind == Kind::MailDraft {
            (true, now.pointer("/message/id"))
        } else {
            (now["status"] != "cancelled", now.get("etag"))
        };
        let same = version.and_then(Value::as_str) == Some(post);
        match discard_undo::step(live, same) {
            Step::AlreadyRestored => Ok(CompensationStatus::AlreadyRestored),
            Step::Conflict => Ok(CompensationStatus::Conflict),
            Step::Delete => {
                let mut delete = ApiRequest::new("DELETE", endpoint);
                if self.kind == Kind::CalendarCreate {
                    delete = delete.param("sendUpdates", "none");
                }
                Ok(match self.ask(reach, delete).await? {
                    Read::Found(_) => CompensationStatus::Restored,
                    Read::Ends(status) => status,
                })
            }
        }
    }

    /// Sends one call of an undo, and sorts its answer.
    async fn ask(&self, reach: Reach, request: ApiRequest) -> Result<Read, AgentError> {
        let what = format!("{} {}", request.method, request.endpoint);
        let response = match self.api.send_with(request, reach).await {
            Ok(response) => response,
            Err(error) if error.kind() == ErrorKind::AuthorizationRequired => {
                return Ok(Read::Ends(CompensationStatus::NeedsAuthorization));
            }
            Err(error) => return Err(error),
        };
        match discard_undo::read(response.status) {
            Answer::Found => Ok(Read::Found(
                serde_json::from_slice(&response.body).unwrap_or(Value::Null),
            )),
            Answer::Gone => Ok(Read::Ends(CompensationStatus::AlreadyRestored)),
            Answer::Unauthorized => Ok(Read::Ends(CompensationStatus::NeedsAuthorization)),
            Answer::Failed => Err(refuse(format!(
                "Google answered {} to {what}, so the undo stopped",
                response.status
            ))),
        }
    }
}
