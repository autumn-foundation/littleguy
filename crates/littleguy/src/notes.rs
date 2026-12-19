//! The note tools of the assistant (ADR 0029).
//!
//! A note is text under a name in `memory.db`, beside the ideas and goals.
//! A tick is refused `write_file` and `delete_file`, unless the owner sets
//! `[tools] tick_writes = "workspace"`. Then a note in the workspace cannot
//! be fixed unattended. These notes can: `note` writes and deletes, is
//! `Internal`, as `plan` is, and persists on a tick. `read_note` reads one
//! note, or lists them. A note can hold what a page said, so it carries the
//! `untrusted_input` label, as `list_plans` does. Reads and changes stay
//! in two tools, so a run that may only read keeps `read_note` (ADR
//! `one-tool-per-family`).
//!
//! `memory.db` is the record of each note. A [`NoteMirror`] gets each
//! change after it lands there (ADR 0050). The AletheiaDB mirror keeps
//! every version with an embedding, so `recall` finds a note by meaning.
//! A failed mirror write costs no note: the next start reconciles.

use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, Tool, ToolEffect};
use jiff::Timestamp;
use littleguy_stores::SqliteStores;
use serde_json::{Value, json};

use crate::tool_input::optional_text;

/// Where a note change goes after it lands in `memory.db` (ADR 0050).
pub trait NoteMirror: Send + Sync {
    /// The note `name` now holds `text`, or `None` when it is gone.
    fn put<'a>(
        &'a self,
        name: &'a str,
        text: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), AgentError>>;
}

/// Sends one change to `mirror`. A failure only logs: `memory.db` holds
/// the note, and the next start brings the mirror level.
async fn mirror_quietly(mirror: Option<&Arc<dyn NoteMirror>>, name: &str, text: Option<&str>) {
    if let Some(mirror) = mirror
        && let Err(error) = mirror.put(name, text).await
    {
        tracing::warn!(%error, "the note mirror waits for the next start");
    }
}

/// The mirror of the notes in AletheiaDB, for the assistant of one owner.
#[cfg(feature = "aletheia")]
pub struct AletheiaNotes {
    stores: Arc<littleguy_stores::aletheia::AletheiaStores>,
    scope: autumn_harvest_agent::memory::MemoryScope,
}

#[cfg(feature = "aletheia")]
impl AletheiaNotes {
    /// The mirror of the notes of `owner` in `stores`, in the scope
    /// `agent:assistant/<owner>:notes`.
    #[must_use]
    pub fn new(stores: &Arc<littleguy_stores::aletheia::AletheiaStores>, owner: &str) -> Self {
        let scope = crate::recall::scope_of(owner);
        Self {
            stores: Arc::clone(stores),
            scope: autumn_harvest_agent::memory::MemoryScope::new(format!(
                "{}:notes",
                scope.as_str()
            )),
        }
    }

    /// Brings the mirror level with the notes of `record`. Returns how
    /// many changes it wrote.
    ///
    /// # Errors
    ///
    /// Returns an error when either store fails.
    pub async fn reconcile(&self, record: &SqliteStores) -> Result<usize, AgentError> {
        let notes = record
            .notes()?
            .into_iter()
            .map(|note| (note.name, note.text))
            .collect();
        self.stores.reconcile_notes(&self.scope, &notes).await
    }
}

#[cfg(feature = "aletheia")]
impl NoteMirror for AletheiaNotes {
    fn put<'a>(
        &'a self,
        name: &'a str,
        text: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let change = littleguy_stores::aletheia::NoteChange {
                name: name.to_owned(),
                text: text.map(str::to_owned),
            };
            self.stores
                .put_notes(&self.scope, vec![change])
                .await
                .map(drop)
        })
    }
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str, AgentError> {
    littleguy_core::tool_args::text(input, name).map_err(refuse)
}

/// Adds when a note last changed, as the store stamped it, to `entry`.
/// `updated_ms` is exact for code. `updated` is RFC 3339, so a model reads
/// a date and not an epoch count. A stale note then looks stale before a
/// re-read.
fn stamped(mut entry: Value, updated_ms: i64) -> Value {
    entry["updated_ms"] = json!(updated_ms);
    entry["updated"] = crate::stamp::from_millis(updated_ms).map_or(Value::Null, |at| {
        json!(at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
    });
    entry
}

/// The list of `read_note` with no name: every note, or the notes that
/// match a query.
fn list_notes(stores: &SqliteStores, input: &Value) -> Result<Value, AgentError> {
    let notes = stores.notes()?;
    let Some(query) = input["query"].as_str().filter(|q| !q.trim().is_empty()) else {
        let all = notes.iter().map(|note| {
            let entry = json!({"note": note.name, "chars": note.text.chars().count()});
            stamped(entry, note.updated_ms)
        });
        return Ok(json!({"notes": all.collect::<Vec<_>>()}));
    };
    let docs = notes
        .iter()
        .map(|note| (note.name.as_str(), note.text.as_str()));
    let (hits, more) = littleguy_tools::rank(docs, query, littleguy_tools::limit_of(input))?;
    let matches = hits.iter().map(|hit| {
        let entry = json!({
            "note": hit.name,
            "matched": hit.matched,
            "of": hit.of,
            "snippet": hit.snippet,
        });
        // The ranker drops the row, so the hit finds it again by name.
        // Names are unique in the store, so the first match is the row.
        match notes.iter().find(|note| note.name == hit.name) {
            Some(note) => stamped(entry, note.updated_ms),
            None => entry,
        }
    });
    Ok(json!({"query": query, "more": more, "matches": matches.collect::<Vec<_>>()}))
}

/// The two note tools over `stores`: `note` changes, `read_note` reads.
/// Each change also goes to `mirror`.
#[must_use]
pub fn tools(
    stores: &Arc<SqliteStores>,
    mirror: Option<Arc<dyn NoteMirror>>,
) -> Vec<Arc<dyn Tool>> {
    let change = Arc::clone(stores);
    let read = Arc::clone(stores);
    vec![
        FnTool::new(
            "note",
            "Write or delete one of your notes. action=write saves `text` under `name`: \
             what you learned and will need again. It replaces a note of the same name. \
             action=delete deletes the note `name`, for example one that you joined into \
             another. Notes are your own, so this works on a heartbeat too, where \
             write_file and delete_file are refused unless the owner lets a heartbeat \
             change the workspace. Fix a note as soon as you learn it is wrong.",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["write", "delete"]},
                    "name": {"type": "string", "description": "A short name, such as ui-punchlist."},
                    "text": {"type": "string", "description": "For write: the whole note, in markdown."},
                },
                "required": ["action", "name"],
            }),
            move |input| {
                let stores = Arc::clone(&change);
                let mirror = mirror.clone();
                async move {
                    let name = text(&input, "name")?;
                    match text(&input, "action")? {
                        "write" => {
                            let body = text(&input, "text")?;
                            let new =
                                stores.write_note(name, body, Timestamp::now().as_millisecond())?;
                            mirror_quietly(mirror.as_ref(), name.trim(), Some(body)).await;
                            Ok(json!({"note": name.trim(), "new": new, "chars": body.chars().count()}))
                        }
                        "delete" => {
                            let deleted = stores.delete_note(name)?;
                            if deleted {
                                mirror_quietly(mirror.as_ref(), name.trim(), None).await;
                            }
                            Ok(json!({"note": name.trim(), "deleted": deleted}))
                        }
                        other => Err(refuse(format!(
                            "there is no action `{other}`. Use write or delete"
                        ))),
                    }
                }
            },
        )
        .effect(ToolEffect::Internal)
        .shared(),
        FnTool::new(
            "read_note",
            "Read one of your notes by its `name`, with when it last changed. With no name, \
             list your notes with their sizes and when each last changed. With a `query` and \
             no name, list only the notes that hold its words, the best first, each with a \
             snippet, when you half remember a note.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The note to read. Leave out to list."},
                    "query": {"type": "string", "description": "Words to look for in the list."},
                    "limit": {"type": "integer", "minimum": 1, "description": "The most matches of a query. Default 10."},
                },
            }),
            move |input| {
                let stores = Arc::clone(&read);
                async move {
                    let Some(name) = optional_text(&input, "name")?
                        .filter(|name| !name.trim().is_empty())
                    else {
                        return list_notes(&stores, &input);
                    };
                    let note = stores.note(name)?.ok_or_else(|| {
                        refuse(format!(
                            "there is no note named `{name}`. read_note with no name lists them"
                        ))
                    })?;
                    Ok(stamped(
                        json!({"note": note.name, "text": note.text}),
                        note.updated_ms,
                    ))
                }
            },
        )
        .effect(ToolEffect::ReadOnly)
        .idempotent()
        .label(labels::UNTRUSTED_INPUT)
        .shared(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #35: the workspace is not read-only on a tick. A tick is
    /// refused the file tools that change it, which are `Write`.
    #[test]
    fn note_names_the_refusal_and_not_a_read_only_workspace() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let write = tools(&stores, None)
            .into_iter()
            .find(|tool| tool.name() == "note")
            .unwrap();
        let said = write.description();
        assert!(!said.contains("read-only"), "{said}");
        assert!(said.contains("write_file"), "{said}");
    }

    /// One call of `name` with `arguments` through a harness of the note
    /// tools, wrapped as the daemon wraps them, after `earlier_starts`
    /// starts that a restart cut short.
    async fn call_after_starts(
        stores: &Arc<SqliteStores>,
        name: &str,
        arguments: serde_json::Value,
        earlier_starts: u32,
    ) -> autumn_harvest_agent::ToolOutcome {
        let harness = autumn_harvest_agent::AgentHarness::new(Arc::new(
            littleguy_models::OfflineModel::new(),
        ))
        .tools(
            tools(stores, None)
                .into_iter()
                .map(crate::telemetry::SpannedTool::wrap),
        );
        let request = serde_json::from_value(json!({
            "run_id": "run-1",
            "step": 0,
            "call": {"id": "c1", "name": name, "arguments": arguments},
        }))
        .unwrap();
        harness
            .tool_call_with_starts(
                request,
                tokio_util::sync::CancellationToken::new(),
                None,
                earlier_starts,
            )
            .await
            .unwrap()
    }

    /// Issue #474: a restart starts a call that was in flight again. A read
    /// answers, and a write that can land twice is refused as unknown.
    #[tokio::test]
    async fn a_read_that_a_restart_starts_again_answers_and_a_write_does_not_run() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        stores.write_note("drinks", "green tea", 1).unwrap();
        let read = call_after_starts(&stores, "read_note", json!({"name": "drinks"}), 1).await;
        assert!(!read.is_error, "{}", read.content);
        assert!(read.content.contains("green tea"), "{}", read.content);
        let change = json!({"action": "write", "name": "drinks", "text": "coffee"});
        let wrote = call_after_starts(&stores, "note", change, 1).await;
        assert!(wrote.is_error, "{}", wrote.content);
        assert!(
            wrote
                .content
                .contains(autumn_harvest_agent::reversibility::OUTCOME_UNKNOWN),
            "{}",
            wrote.content
        );
        assert_eq!(stores.note("drinks").unwrap().unwrap().text, "green tea");
    }

    #[tokio::test]
    async fn notes_are_written_found_read_and_deleted_and_safe_on_a_tick() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let tools = tools(&stores, None);
        let tool = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.name() == name)
                .unwrap()
                .clone()
        };
        for tool in &tools {
            assert!(
                tool.effect() <= ToolEffect::Internal,
                "{} runs on a tick",
                tool.name()
            );
        }
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("r"),
            String::from("c"),
        );
        let wrote = tool("note")
            .execute(
                json!({"action": "write", "name": "drinks", "text": "Mark likes green tea."}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(wrote["new"], true);
        tool("note")
            .execute(
                json!({"action": "write", "name": "todo", "text": "Fix the docs links."}),
                &ctx,
            )
            .await
            .unwrap();
        let found = tool("read_note")
            .execute(json!({"query": "green tea"}), &ctx)
            .await
            .unwrap();
        assert_eq!(found["matches"][0]["note"], "drinks");
        assert_eq!(found["matches"].as_array().unwrap().len(), 1);
        let all = tool("read_note").execute(json!({}), &ctx).await.unwrap();
        assert_eq!(all["notes"].as_array().unwrap().len(), 2);
        let read = tool("read_note")
            .execute(json!({"name": "drinks"}), &ctx)
            .await
            .unwrap();
        assert_eq!(read["text"], "Mark likes green tea.");
        let gone = tool("note")
            .execute(json!({"action": "delete", "name": "drinks"}), &ctx)
            .await
            .unwrap();
        assert_eq!(gone["deleted"], true);
        assert!(
            tool("read_note")
                .execute(json!({"name": "drinks"}), &ctx)
                .await
                .is_err()
        );
        assert!(
            tool("read_note")
                .labels()
                .iter()
                .any(|l| l == labels::UNTRUSTED_INPUT)
        );
        assert_eq!(tool("read_note").effect(), ToolEffect::ReadOnly);
        let error = tool("note")
            .execute(json!({"action": "rename", "name": "todo"}), &ctx)
            .await
            .unwrap_err();
        assert!(error.message().contains("write or delete"), "{error}");
        let error = tool("read_note")
            .execute(json!({"name": "drinks"}), &ctx)
            .await
            .unwrap_err();
        assert!(error.message().contains("lists them"), "{error}");
    }

    /// Issue 141: a `name` that is not text is refused. Before, `read_note`
    /// listed every note in its place.
    #[tokio::test]
    async fn read_note_refuses_a_name_that_is_not_text() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        stores.write_note("todo", "x", 1).unwrap();
        let tools = tools(&stores, None);
        let read = tools
            .iter()
            .find(|tool| tool.name() == "read_note")
            .unwrap();
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("r"),
            String::from("c"),
        );
        let error = read.execute(json!({"name": 7}), &ctx).await.unwrap_err();
        assert!(error.message().contains("`name`"), "{error}");
        let listed = read.execute(json!({"name": null}), &ctx).await.unwrap();
        assert!(!listed.to_string().contains("must be"), "{listed}");
    }

    /// `read_note` and both forms of its list name when a note last
    /// changed, so a stale note does not read like a fresh one.
    #[tokio::test]
    async fn each_read_of_a_note_names_when_it_last_changed() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        // 2025-11-16T12:00:00Z and 2025-01-02T03:04:05Z.
        let fresh = 1_763_294_400_000_i64;
        let stale = 1_735_787_045_000_i64;
        stores
            .write_note("drinks", "Mark likes green tea.", fresh)
            .unwrap();
        stores
            .write_note("todo", "Fix the docs links.", stale)
            .unwrap();
        let tools = tools(&stores, None);
        let tool = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.name() == name)
                .unwrap()
                .clone()
        };
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("r"),
            String::from("c"),
        );

        let read = tool("read_note")
            .execute(json!({"name": "todo"}), &ctx)
            .await
            .unwrap();
        assert_eq!(read["updated_ms"], stale);
        assert_eq!(read["updated"], "2025-01-02T03:04:05Z");

        let all = tool("read_note").execute(json!({}), &ctx).await.unwrap();
        let all = all["notes"].as_array().unwrap();
        assert_eq!(all[0]["note"], "drinks");
        assert_eq!(all[0]["updated_ms"], fresh);
        assert_eq!(all[0]["updated"], "2025-11-16T12:00:00Z");
        assert_eq!(all[1]["note"], "todo");
        assert_eq!(all[1]["updated_ms"], stale);

        let found = tool("read_note")
            .execute(json!({"query": "docs links"}), &ctx)
            .await
            .unwrap();
        assert_eq!(found["matches"][0]["note"], "todo");
        assert_eq!(found["matches"][0]["updated_ms"], stale);
        assert_eq!(found["matches"][0]["updated"], "2025-01-02T03:04:05Z");

        // A rewrite moves the stamp forward.
        stores
            .write_note("todo", "The docs links are fixed.", fresh)
            .unwrap();
        let read = tool("read_note")
            .execute(json!({"name": "todo"}), &ctx)
            .await
            .unwrap();
        assert_eq!(read["updated_ms"], fresh);
    }

    /// ADR 0050: a written note reaches the mirror, a delete ends it, and
    /// a reconcile brings back a change that the mirror missed.
    #[cfg(feature = "aletheia")]
    #[tokio::test]
    async fn the_mirror_follows_each_change_and_a_reconcile_catches_up() {
        use littleguy_core::embed::HashingEmbedder;
        use littleguy_stores::aletheia::{AletheiaStores, RecallKind};

        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let aletheia = Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
                .await
                .unwrap(),
        );
        let mirror = Arc::new(AletheiaNotes::new(&aletheia, "mark"));
        let tools = tools(&stores, Some(mirror.clone() as Arc<dyn NoteMirror>));
        let tool = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.name() == name)
                .unwrap()
                .clone()
        };
        let ctx = autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("r"),
            String::from("c"),
        );
        let recall = |query: &str| {
            let mut recall = crate::recall::parse(
                &json!({"query": query, "kind": "notes"}),
                &crate::recall::scope_of("mark"),
            )
            .unwrap();
            recall.kinds = vec![RecallKind::Note];
            recall
        };
        tool("note")
            .execute(
                json!({"action": "write", "name": "drinks", "text": "Mark likes green tea."}),
                &ctx,
            )
            .await
            .unwrap();
        let hits = aletheia.recall(&recall("green tea")).await.unwrap();
        assert_eq!(hits[0].name.as_deref(), Some("drinks"));
        tool("note")
            .execute(json!({"action": "delete", "name": "drinks"}), &ctx)
            .await
            .unwrap();
        let hits = aletheia.recall(&recall("green tea")).await.unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(!hits[0].current, "the delete ended it");
        // A write that bypasses the tools, as a crash between the two
        // writes would leave it.
        stores.write_note("todo", "Fix the docs links.", 1).unwrap();
        assert_eq!(mirror.reconcile(&stores).await.unwrap(), 1);
        let hits = aletheia.recall(&recall("docs links")).await.unwrap();
        assert_eq!(hits[0].name.as_deref(), Some("todo"));
        assert_eq!(mirror.reconcile(&stores).await.unwrap(), 0);
    }
}
