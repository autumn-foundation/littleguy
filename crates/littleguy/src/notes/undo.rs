//! `note` takes back its own write (ADR `a-note-takes-back-its-own-write`).
//!
//! `note` is the first tool of littleguy that compensates. Each write and
//! each delete of a note raises its version, a write counter in
//! `memory.db` that outlives the note. A captured call runs in four steps:
//!
//! - `classify` reads the version, and returns `Clean` with
//!   `IfMatch { version }` and the `VersionCas` fence.
//! - `execute_effect` writes only at that version, in one transaction, and
//!   keeps the prior text under the forward key of the call. Its token
//!   holds refs only: the version before, the target `note:<name>` and the
//!   version after. The note text stays out of the token.
//! - `compensate` reads the version now and picks a step with
//!   [`littleguy_core::note_undo::step`]. At the version after the write,
//!   it puts the prior text back. At the version before, it raises the
//!   version, so a late write fails for good. At any other version it
//!   writes nothing and gives `Conflict`. A second undo gives
//!   `AlreadyRestored`.
//!   The version now can be one that an undo of a later write left. It
//!   then counts as the version whose text that undo brought back, so an
//!   undo of two writes of one note, newest first, reaches both.
//! - The case of the fence runs the tool over a fresh store, whose writes
//!   another writer can cut into. `conformance::check` runs it in a test.
//!
//! Each call is captured, also one that breaks a rule. A capture that reads
//! as irreversible demotes `note` when the call runs, because the tool
//! declares `Clean`. The refusal of a call is `ErrorKind::Refused`, because
//! it changed nothing. Any other kind reads as an unknown outcome, and
//! holds the next `note` call (issue #656).
//!
//! A call with no `IfMatch` precondition runs as before: an op that does
//! not opt in to reversibility writes the note with no guard, and gets no
//! token. Nothing changes for the owner until `Enforce`, because a shadow
//! run keeps no undo registry.

use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest::jiff::{SignedDuration, Timestamp as HarvestTime};
use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::reversibility::conformance::{CaseCall, CaseRig, FenceCase, FenceTarget};
use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, DEFAULT_UNDO_WINDOW, Executed, Fence, Inverse, Precondition,
    Reversibility, TargetRef, UndoToken,
};
use autumn_harvest_agent::{AgentError, ErrorKind, Tool, ToolContext, ToolEffect};
use jiff::Timestamp;
use littleguy_core::note_undo::{self, Step};
use littleguy_stores::SqliteStores;
use littleguy_stores::notes::{Guarded, GuardedChange, GuardedRestore};
use serde_json::{Value, json};

use super::{NoteMirror, mirror_quietly, text};

/// The prefix of the target of a note.
const TARGET: &str = "note:";

/// The prefix of the target of a note whose name does not fit in a target.
/// No target of a name starts with it, so the two never collide.
const DIGEST_TARGET: &str = "note-sha256:";

/// What the model reads about `note`.
const DESCRIPTION: &str = "Write or delete one of your notes. action=write saves `text` under \
    `name`: what you learned and will need again. It replaces a note of the same name. \
    action=delete deletes the note `name`, for example one that you joined into another. Notes \
    are your own, so this works on a heartbeat too, where write_file and delete_file are refused \
    unless the owner lets a heartbeat change the workspace. Fix a note as soon as you learn it is \
    wrong.";

/// A refusal of a call that changed nothing.
fn refused(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Refused, message)
}

/// `error` of a write, as a refusal when the call broke a rule. The readers
/// of the input and the store give `Tool` only before the write.
fn as_refusal(error: AgentError) -> AgentError {
    if error.kind() == ErrorKind::Tool {
        refused(error.message())
    } else {
        error
    }
}

/// The `note` tool: it writes and deletes notes, and takes back its own
/// write.
pub struct NoteTool {
    /// The store of the notes. Only a case whose memory store did not
    /// open holds an error, and then each call fails with it.
    stores: Result<Arc<SqliteStores>, AgentError>,
    mirror: Option<Arc<dyn NoteMirror>>,
    /// The other writer of the conformance case. It is `None` outside it.
    race: Option<Arc<Race>>,
}

impl std::fmt::Debug for NoteTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoteTool")
            .field("mirror", &self.mirror.is_some())
            .field("race", &self.race.is_some())
            .finish_non_exhaustive()
    }
}

impl NoteTool {
    /// The tool over `stores`. Each change also goes to `mirror`.
    #[must_use]
    pub const fn new(stores: Arc<SqliteStores>, mirror: Option<Arc<dyn NoteMirror>>) -> Self {
        Self {
            stores: Ok(stores),
            mirror,
            race: None,
        }
    }

    fn stores(&self) -> Result<&Arc<SqliteStores>, AgentError> {
        self.stores.as_ref().map_err(Clone::clone)
    }

    /// The write that the case of the fence cuts into this call, if armed.
    fn cut_in(&self) -> Option<&'static str> {
        self.race.as_ref().and_then(|race| race.take())
    }

    /// Notes what the cut-in write left, for the case of the fence.
    fn record(&self, cut_in: Option<i64>) {
        if let (Some(race), Some(version)) = (&self.race, cut_in) {
            race.landed(version);
        }
    }

    /// The unguarded write or delete of a call with no precondition.
    async fn change(&self, input: &Value) -> Result<Value, AgentError> {
        let stores = self.stores()?;
        let name = text(input, "name")?;
        match text(input, "action")? {
            "write" => {
                let body = text(input, "text")?;
                let new = stores.write_note(name, body, Timestamp::now().as_millisecond())?;
                mirror_quietly(self.mirror.as_ref(), name.trim(), Some(body)).await;
                Ok(json!({"note": name.trim(), "new": new, "chars": body.chars().count()}))
            }
            "delete" => {
                let deleted = stores.delete_note(name)?;
                if deleted {
                    mirror_quietly(self.mirror.as_ref(), name.trim(), None).await;
                }
                Ok(json!({"note": name.trim(), "deleted": deleted}))
            }
            other => Err(super::refuse(format!(
                "there is no action `{other}`. Use write or delete"
            ))),
        }
    }

    /// The guarded write or delete of a call at version `expect`, with the
    /// token that takes it back.
    async fn guarded(
        &self,
        input: &Value,
        expect: i64,
        ctx: &ToolContext,
    ) -> Result<Executed, AgentError> {
        let stores = self.stores()?;
        let name = text(input, "name")?;
        let body = match text(input, "action")? {
            "write" => Some(text(input, "text")?),
            "delete" => None,
            other => {
                return Err(refused(format!(
                    "there is no action `{other}`. Use write or delete"
                )));
            }
        };
        let target = target_of(name);
        let now = HarvestTime::now();
        let until = ctx.undo_deadline.unwrap_or_else(|| window_end(now));
        let key = ctx.effect_key();
        let change = GuardedChange {
            name,
            text: body,
            expect,
            key: &key,
            now_ms: now.as_millisecond(),
            until_ms: until.as_millisecond(),
            cut_in: self.cut_in(),
        };
        let (version, existed) = match stores.change_note_if(&change)? {
            Guarded::Landed {
                version,
                existed,
                cut_in,
            } => {
                self.record(cut_in);
                (version, existed)
            }
            Guarded::Moved { cut_in, .. } | Guarded::Gone { cut_in } => {
                self.record(cut_in);
                return Err(refused(format!(
                    "the note `{}` changed after this call read it, so nothing was written. \
                     Read it again first",
                    name.trim()
                )));
            }
        };
        mirror_quietly(self.mirror.as_ref(), name.trim(), body).await;
        let output = body.map_or_else(
            || json!({"note": name.trim(), "deleted": existed}),
            |body| json!({"note": name.trim(), "new": !existed, "chars": body.chars().count()}),
        );
        let mut data = json!({"before": expect});
        if !target.as_str().starts_with(TARGET) {
            data["name"] = json!(name.trim());
        }
        let token = UndoToken::new(key, target, Inverse::Native { data })
            .with_post_version(version.to_string())
            .with_valid_until(until)
            .with_fence(Fence::VersionCas)
            .with_idempotent_inverse();
        let mut executed = Executed::new(output).with_undo(token);
        if let Some(sent) = ctx.precondition.clone() {
            executed = executed.with_precondition_echo(sent);
        }
        Ok(executed)
    }

    /// The undo of the write that `token` names.
    async fn undo(&self, token: &UndoToken) -> Result<CompensationStatus, AgentError> {
        let stores = self.stores()?;
        let (Some(name), Some(before), Some(post)) = (
            name_of(token),
            before_of(token.inverse()),
            token
                .post_version()
                .and_then(|post| post.parse::<i64>().ok()),
        ) else {
            return Ok(CompensationStatus::Unsupported);
        };
        let prior = stores.note_prior(token.key())?;
        if prior.as_ref().is_some_and(|prior| prior.name != name) {
            return Ok(CompensationStatus::Unsupported);
        }
        let now = stores.note_version(name)?;
        let undone = prior.as_ref().and_then(|prior| prior.undone);
        // The undo of this write is the newest one, so the step reads it.
        let current = if undone == Some(now) {
            now
        } else {
            stores.note_settled(name, now)?
        };
        let step = note_undo::step(before, post, current, undone);
        // The guard of a step that writes is `current`. The note is at
        // `now`, which holds the same text, so the write lands only there.
        let Some(expect) = note_undo::guard(step, before, post).map(|_| now) else {
            return Ok(match step {
                Step::AlreadyRestored => CompensationStatus::AlreadyRestored,
                _ => CompensationStatus::Conflict,
            });
        };
        let put_back = step == Step::Restore;
        if put_back && prior.is_none() {
            // The window of the prior closed, so its text is gone.
            return Ok(CompensationStatus::Expired);
        }
        let restore = GuardedRestore {
            name,
            key: token.key(),
            expect,
            put_back,
            now_ms: Timestamp::now().as_millisecond(),
            cut_in: self.cut_in(),
        };
        match stores.restore_note_if(&restore)? {
            Guarded::Landed { cut_in, .. } => {
                self.record(cut_in);
                if let Some(prior) = prior.filter(|_| put_back) {
                    mirror_quietly(self.mirror.as_ref(), name, prior.text.as_deref()).await;
                    return Ok(CompensationStatus::Restored);
                }
                Ok(CompensationStatus::Fenced)
            }
            Guarded::Moved { cut_in, .. } => {
                self.record(cut_in);
                Ok(CompensationStatus::Conflict)
            }
            Guarded::Gone { cut_in } => {
                self.record(cut_in);
                Ok(CompensationStatus::Expired)
            }
        }
    }
}

/// The target of the note `name`. A name too long for a target goes by its
/// digest.
fn target_of(name: &str) -> TargetRef {
    let name = name.trim();
    TargetRef::new(format!("{TARGET}{name}"))
        .or_else(|_| {
            let digest = littleguy_core::note_name::digest(name);
            TargetRef::new(format!("{DIGEST_TARGET}{digest}"))
        })
        .unwrap_or_default()
}

/// The name of the note that `token` names. The inverse holds a name that
/// did not fit in the target.
fn name_of(token: &UndoToken) -> Option<&str> {
    if let Some(name) = token.target().as_str().strip_prefix(TARGET) {
        return Some(name);
    }
    let Inverse::Native { data } = token.inverse() else {
        return None;
    };
    data["name"]
        .as_str()
        .filter(|name| target_of(name) == *token.target())
}

/// The version before the write, from the inverse of its token.
fn before_of(inverse: &Inverse) -> Option<i64> {
    match inverse {
        Inverse::Native { data } => data["before"].as_i64(),
        _ => None,
    }
}

/// The end of the default undo window after `now`.
fn window_end(now: HarvestTime) -> HarvestTime {
    let window = SignedDuration::try_from(DEFAULT_UNDO_WINDOW).unwrap_or(SignedDuration::ZERO);
    now.checked_add(window).unwrap_or(now)
}

/// The version that a precondition names, when it is an `IfMatch`.
fn version_of(precondition: Option<&Precondition>) -> Option<i64> {
    match precondition {
        Some(Precondition::IfMatch { version }) => version.parse().ok(),
        _ => None,
    }
}

impl Tool for NoteTool {
    fn name(&self) -> &'static str {
        "note"
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["write", "delete"]},
                "name": {"type": "string", "description": "A short name, such as ui-punchlist."},
                "text": {"type": "string", "description": "For write: the whole note, in markdown."},
            },
            "required": ["action", "name"],
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move { self.change(&input).await.map_err(as_refusal) })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Internal
    }

    fn reversibility(&self) -> Reversibility {
        Reversibility::Clean
    }

    fn compensates(&self) -> bool {
        true
    }

    fn captures(&self) -> bool {
        true
    }

    fn fence(&self) -> Fence {
        Fence::VersionCas
    }

    fn fence_case(&self) -> Option<FenceCase> {
        Some(FenceCase::new(rig))
    }

    fn classify<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Classified, AgentError>> {
        Box::pin(async move {
            // A call with no name reads as the empty name here. The guarded
            // write then refuses it and says why.
            let name = input["name"].as_str().unwrap_or_default();
            let version = self.stores()?.note_version(name)?;
            Ok(Classified::new(Reversibility::Clean, target_of(name))
                .with_precondition(Precondition::IfMatch {
                    version: version.to_string(),
                })
                .with_fence(Fence::VersionCas))
        })
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        Box::pin(async move {
            match version_of(ctx.precondition.as_ref()) {
                Some(expect) => self.guarded(&input, expect, ctx).await,
                None => self.change(&input).await.map(Executed::new),
            }
            .map_err(as_refusal)
        })
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(self.undo(token))
    }
}

/// The other writer of the conformance case: one armed write that lands
/// inside the next guarded write of the tool, before its check.
#[derive(Debug, Default)]
struct Race {
    armed: Mutex<bool>,
    raced: Mutex<Option<String>>,
}

/// The text of the other writer.
const OTHER: &str = "another writer";

impl Race {
    /// The armed write, once.
    fn take(&self) -> Option<&'static str> {
        let mut armed = self.armed.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *armed).then_some(OTHER)
    }

    fn landed(&self, version: i64) {
        *self.raced.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(seen(Some(OTHER), version));
    }
}

/// An observation of a note: its text and its version.
fn seen(text: Option<&str>, version: i64) -> String {
    format!("{text:?}@{version}")
}

/// The target of the case: the note of the call in a fresh store.
struct CaseNotes {
    stores: Result<Arc<SqliteStores>, AgentError>,
    race: Arc<Race>,
}

impl CaseNotes {
    fn observe_now(&self, call: &CaseCall) -> Result<String, AgentError> {
        let stores = self.stores.as_ref().map_err(Clone::clone)?;
        let name = call.input["name"].as_str().unwrap_or_default();
        let text = stores.note(name)?.map(|note| note.text);
        Ok(seen(text.as_deref(), stores.note_version(name)?))
    }

    fn interfere_now(&self, call: &CaseCall) -> Result<String, AgentError> {
        let stores = self.stores.as_ref().map_err(Clone::clone)?;
        let name = call.input["name"].as_str().unwrap_or_default();
        stores.write_note(name, "an outside edit", Timestamp::now().as_millisecond())?;
        self.observe_now(call)
    }
}

impl FenceTarget for CaseNotes {
    fn observe<'a>(&'a self, call: &'a CaseCall) -> BoxFuture<'a, Result<String, AgentError>> {
        Box::pin(std::future::ready(self.observe_now(call)))
    }

    fn interfere<'a>(&'a self, call: &'a CaseCall) -> BoxFuture<'a, Result<String, AgentError>> {
        Box::pin(std::future::ready(self.interfere_now(call)))
    }

    fn arm_race<'a>(&'a self, _call: &'a CaseCall) -> BoxFuture<'a, Result<(), AgentError>> {
        *self
            .race
            .armed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
        Box::pin(std::future::ready(Ok(())))
    }

    fn raced<'a>(
        &'a self,
        _call: &'a CaseCall,
    ) -> BoxFuture<'a, Result<Option<String>, AgentError>> {
        let raced = self
            .race
            .raced
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Box::pin(std::future::ready(Ok(raced)))
    }
}

/// A fresh rig of the case: the tool over a memory store that holds one
/// note, with another writer that can cut into each guarded write.
fn rig() -> CaseRig {
    let stores = SqliteStores::open_in_memory()
        .map(Arc::new)
        .map_err(|error| AgentError::new(ErrorKind::Config, error.to_string()));
    if let Ok(stores) = &stores
        && let Err(error) = stores.write_note("todo", "the first text", 0)
    {
        tracing::warn!(%error, "the fence case of note starts with no note");
    }
    let race = Arc::new(Race::default());
    let tool = NoteTool {
        stores: stores.clone(),
        mirror: None,
        race: Some(Arc::clone(&race)),
    };
    let target = CaseNotes { stores, race };
    let input = json!({"action": "write", "name": "todo", "text": "the text of the tool"});
    CaseRig::new(Arc::new(tool), Arc::new(target), input)
}

#[cfg(test)]
mod tests;
