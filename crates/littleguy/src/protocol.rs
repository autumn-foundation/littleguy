//! The wire form between the `lg` commands and `lg serve`.
//!
//! One connection carries one request line and one response line, each a
//! JSON object tagged by `kind`. The socket is local and private, so the
//! protocol has no version field yet. The client and the daemon ship in one
//! binary.
//!
//! Other programs of the same user read it too, such as a table that runs
//! each character as an `lg serve`. So a new field is optional: an older
//! reader ignores it, and a reply from an older daemon leaves it out. A new
//! request field that guards an action comes back confirmed in the answer,
//! because an older daemon drops it and acts unguarded.
//!
//! One request has more than one response line: `chat_stream` gets a
//! [`Piece`] line for each piece of text while the model writes, then the
//! response line (issue #67).

use std::collections::BTreeMap;

use littleguy_core::thread_model::ThreadModel;
use littleguy_core::{MessageId, OpRunId, SubthreadId, ThreadMessageId};
pub use littleguy_stores::seen::{KeptNews, SeenMark};
use serde::{Deserialize, Serialize};

/// The largest request line, in bytes, with its newline. The daemon
/// refuses a longer line. An `editor_answer` of the owner may be longer,
/// up to `littleguy_core::request_size::MAX_ANSWER_BYTES`.
pub use littleguy_core::request_size::MAX_REQUEST_BYTES;

/// The error text for a request line above [`MAX_REQUEST_BYTES`]. The
/// daemon and the client give the same text.
#[must_use]
pub fn too_long() -> String {
    too_long_for(MAX_REQUEST_BYTES)
}

/// The error text for a request line above `limit` bytes.
#[must_use]
pub fn too_long_for(limit: usize) -> String {
    format!("the request is longer than {limit} bytes")
}

/// A chat with the id `message_id` whose request line, with its newline,
/// has `bytes` bytes.
#[cfg(test)]
pub fn chat_of(bytes: usize, message_id: &str) -> Request {
    let chat = |text: String| Request::Chat {
        message_id: String::from(message_id),
        text,
    };
    let empty = serde_json::to_vec(&chat(String::new())).unwrap().len() + 1;
    chat("x".repeat(bytes - empty))
}

/// The overlay pointer that `overlay_activate` expects (ADR 0013). A
/// caller copies both fields from the `overlays` answer that it read.
///
/// Both fields are required, and `null` means the same as in `overlays`:
/// no active version, or no move yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedPointer {
    /// The active version, or `None`. It is `active` of `overlays`.
    #[serde(deserialize_with = "Option::deserialize")]
    pub active: Option<u64>,
    /// The `seq` of the last move of the pointer, or `None` before the
    /// first move. It is `head` of `overlays`. A move away and back
    /// changes it, while the active version looks the same.
    #[serde(deserialize_with = "Option::deserialize")]
    pub head: Option<u64>,
}

/// An `expected` that is present. An explicit `null` is an error, so it
/// never falls back to an unchecked activation.
///
/// # Errors
///
/// Returns the error of the deserializer, also for `null`.
fn present<'de, D>(deserializer: D) -> Result<Option<ExpectedPointer>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    ExpectedPointer::deserialize(deserializer).map(Some)
}

/// Reject typos on open without making stored models or replies from newer
/// daemons unreadable. An omitted or null choice still means the main chat.
fn requested_model<'de, D>(deserializer: D) -> Result<Option<ThreadModel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    fn effort<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<littleguy_core::ModelReasoning>, D::Error> {
        Option::deserialize(d)
            .map_err(|e| serde::de::Error::custom(format!("model.reasoning: {e}")))
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Choice {
        provider: Option<littleguy_core::ModelProvider>,
        name: Option<String>,
        #[serde(default, deserialize_with = "effort")]
        reasoning: Option<littleguy_core::ModelReasoning>,
    }

    Ok(
        Option::<Choice>::deserialize(deserializer)?.map(|choice| ThreadModel {
            provider: choice.provider,
            name: choice.name,
            reasoning: choice.reasoning,
        }),
    )
}

/// One request to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    /// A message for the assistant, from `lg chat`.
    Chat {
        /// The id of the message. A retry with the same id delivers it once.
        /// The history shows the message only when the id starts with
        /// `cli-` (ADR `a-named-message-is-a-turn`).
        message_id: String,
        /// The text.
        text: String,
    },
    /// A message for the assistant, as `chat`, with the text of the answer
    /// while the model writes it. The daemon writes a [`Piece`] line for
    /// each piece, then the response line.
    ChatStream {
        /// The id of the message. A retry with the same id delivers it once.
        /// The history shows the message only when the id starts with
        /// `cli-` (ADR `a-named-message-is-a-turn`).
        message_id: String,
        /// The text.
        text: String,
        /// Whether the stream has a [`Piece::Tool`] line for each tool call
        /// (ADR `the-chat-says-what-it-does`). An older client reads a line
        /// that it does not know as the answer, so it must ask.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tools: bool,
    },
    /// A message for the assistant from an editor such as Zed, through `lg
    /// acp` (ADR `the-assistant-in-an-editor`). It streams as `chat_stream`
    /// does, with a [`Piece::Tool`] line for each tool call of its op. Only
    /// the owner may.
    EditorChat {
        /// The id of the message. A retry with the same id delivers it once.
        message_id: String,
        /// The text.
        text: String,
        /// The folder of the editor, when it lends its files to the op.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        editor: Option<EditorFolder>,
    },
    /// A decision on a call that waits, from an editor. It streams as
    /// `editor_chat` does: the op goes on, and its editor calls reach the
    /// editor that decided. Only the owner may.
    EditorDecide {
        /// The key of the stream, as the id of an editor message.
        message_id: String,
        /// The id of the approval.
        id: i64,
        /// Whether the owner approves the call.
        approve: bool,
        /// Why the owner refuses it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// The folder of the editor, when it lends its files to the op.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        editor: Option<EditorFolder>,
    },
    /// The result of a [`Piece::EditorCall`], from the editor. Only the
    /// owner may.
    EditorAnswer {
        /// The id of the editor call.
        call: String,
        /// What the editor did.
        answer: EditorAnswer,
    },
    /// The owner cancelled the editor message `message_id`, so its op
    /// stops. Each editor call of the op that waits ends at once, and each
    /// later tool call of the op fails without running. A call of the op
    /// that waits for a decision ends with an interrupt. The model may
    /// still finish its turn. It answers at once, beside the loop. The
    /// message can also be a `chat_stream`: the Stop button of zerg sends
    /// this. Only the owner may.
    EditorStop {
        /// The id of the editor message or decision whose op stops.
        message_id: String,
    },
    /// The op of the assistant that runs now, whatever started it: a
    /// message, a heartbeat, a wake, or work that goes on after a decision
    /// (ADR `the-owner-stops-any-op`). It answers at once, beside the loop.
    /// Only the owner may.
    Running,
    /// The owner stops the op that `running` named, so each later tool call
    /// of it fails without running, and a call of it that waits for a
    /// decision ends. The tool call that runs now still ends. It answers
    /// `stopped` at once, beside the loop. Another op that runs by now goes
    /// on. Only the owner may.
    StopRun {
        /// The `run` of the op.
        run: OpRunId,
    },
    /// A command that the owner typed in an editor, such as `/ahead 12`.
    /// The daemon runs the owner request that it names, and answers with a
    /// reply of the text that `lg` prints. Only the owner may.
    EditorCommand {
        /// The line, with its slash.
        line: String,
    },
    /// Whether the conversation that goes on holds a message of a thread
    /// of an editor. The bridge asks it to reopen a thread whose id names
    /// no conversation, or an older one (ADR
    /// `an-editor-thread-outlives-a-restart`). It changes nothing. Only the
    /// owner may.
    EditorThread {
        /// The session id of the thread.
        session: String,
    },
    /// The last turns of the conversation that goes on, for a thread of an
    /// editor that reopens. It also holds the turns that the window
    /// dropped (issue #590). It changes nothing. Only the owner may.
    EditorReplay {
        /// The id of that conversation in the listing, if it has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation: Option<i64>,
    },
    /// A message for the assistant from a colleague: an agent that is not
    /// the owner, such as the agent that raised this one on zerg. The
    /// daemon frames the text with the name of the colleague. While it is
    /// in the conversation, each call that does more than read waits for
    /// the owner (ADR `a-colleague-is-not-the-owner`).
    ChatFrom {
        /// The id of the message. A retry with the same id delivers it once.
        message_id: String,
        /// Who wrote it, such as `guest:vesper`. It never names the owner.
        from: String,
        /// The text.
        text: String,
    },
    /// List the side threads, the newest change first (ADR
    /// `a-littleguy-has-side-threads`). Only the owner may.
    Subthreads,
    /// Read one side thread: its name and where it stands. A page asks this
    /// each few seconds, so the read takes one row and not the list. Only
    /// the owner may.
    SubthreadShow {
        /// The thread.
        thread: SubthreadId,
    },
    /// Open a side thread: another conversation with the same assistant,
    /// beside this one. It runs nothing until its first message. Only the
    /// owner may.
    SubthreadOpen {
        /// The id of the request. A retry with the same id opens one thread.
        key: String,
        /// The name. A thread with no name takes it from its first message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// The project where the thread has a project Sprite of its own,
        /// which zerg makes for it (ADR `a-thread-with-its-own-sprite`).
        /// Without it, the thread works as any other one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        /// The model of the thread. Without it, the thread runs on the one
        /// of the main chat (ADR `a-thread-picks-its-model`).
        #[serde(
            default,
            deserialize_with = "requested_model",
            skip_serializing_if = "Option::is_none"
        )]
        model: Option<ThreadModel>,
    },
    /// Give a side thread another name. Only the owner may.
    SubthreadRename {
        /// The thread.
        thread: SubthreadId,
        /// The new name.
        title: String,
    },
    /// Put a side thread away. It keeps its history. A thread that works
    /// or waits for the owner refuses. Only the owner may.
    SubthreadArchive {
        /// The thread.
        thread: SubthreadId,
    },
    /// Take an archived side thread back. Only the owner may.
    SubthreadRestore {
        /// The thread.
        thread: SubthreadId,
    },
    /// Read the messages of a side thread that got no answer (ADR
    /// `a-side-thread-keeps-an-unanswered-message`). Only the owner may.
    SubthreadUnanswered {
        /// The thread.
        thread: SubthreadId,
    },
    /// Send each message that got no answer again. A message goes out once,
    /// so a second request sends nothing. Only the owner may.
    SubthreadResend {
        /// The thread. Without it, each thread that is not archived.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<SubthreadId>,
        /// Only this message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<ThreadMessageId>,
    },
    /// Let each message of a side thread go that got no answer. Only the
    /// owner may.
    SubthreadDismiss {
        /// The thread.
        thread: SubthreadId,
        /// Only this message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<ThreadMessageId>,
    },
    /// Send `request` to a side thread. A thread takes a chat, a decision
    /// of its own call, and a read of its conversation and its files. Only
    /// the owner may.
    InSubthread {
        /// The thread.
        thread: SubthreadId,
        /// What the thread gets.
        request: Box<Self>,
    },
    /// Redeem a pairing code. Only the owner may.
    Pair {
        /// The code, as the stranger read it out.
        code: String,
    },
    /// List the allowed senders of every channel. Only the owner may.
    Pairs,
    /// Take a paired sender off its channel. Only the owner may.
    Unpair {
        /// The sender id, such as `discord:123`.
        sender: String,
    },
    /// A link that connects one account of an integration. Only the owner
    /// may.
    Connect {
        /// The integration key from the config, such as `google`.
        integration: String,
    },
    /// List the OAuth connections. Only the owner may.
    Connections,
    /// Delete one OAuth connection. Only the owner may.
    Disconnect {
        /// The integration key.
        integration: String,
        /// The connection id.
        connection: String,
    },
    /// List the calls that wait for an approval. Only the owner may.
    Approvals,
    /// Run the call that waits as request `id`. Only the owner may.
    Approve {
        /// The request number.
        id: i64,
    },
    /// Refuse the call that waits as request `id`. Only the owner may.
    Deny {
        /// The request number.
        id: i64,
        /// Why, for the assistant.
        reason: Option<String>,
    },
    /// Undo an earlier step of the op that waits, and each step after it
    /// (ADR `the-owner-undoes-a-step`). The undo runs before the next turn
    /// of the assistant, so the call that waits still needs its decision.
    /// Only the owner may.
    Undo {
        /// The request number. `None` takes the call that waits.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<i64>,
        /// The step: its `round:position` from the approval, or its call id.
        call: String,
    },
    /// Say what happened to an earlier call whose outcome nobody knows. It
    /// lifts the hold on its tool, and the call that waits still needs its
    /// decision (ADR `the-owner-undoes-a-step`). Only the owner may.
    Reconcile {
        /// The request number of the call that waits.
        id: i64,
        /// What happened.
        happened: Happened,
    },
    /// Ask the model for a profile overlay from the assistant transcript.
    /// Only the owner may.
    RefinePropose,
    /// List the overlay versions of the assistant. Only the owner may.
    Overlays,
    /// Show one overlay version. Only the owner may.
    OverlayShow {
        /// The version.
        version: u64,
    },
    /// Store an overlay as a new version. Only the owner may.
    OverlayPut {
        /// The overlay JSON.
        overlay: String,
    },
    /// Make one version the active one. Only the owner may.
    OverlayActivate {
        /// The version.
        version: u64,
        /// The pointer that the caller read. With it, the pointer moves
        /// only when no move came in between, and the store checks that in
        /// the swap transaction. Otherwise the answer is `overlay_moved`,
        /// and nothing changes. With no `expected`, the daemon reads the
        /// pointer itself, so a move after the caller read `overlays` goes
        /// unseen. An older daemon drops this field, so the answer says
        /// `guarded` when the daemon checked it.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present"
        )]
        expected: Option<ExpectedPointer>,
    },
    /// Activate the version that was active before. Only the owner may.
    OverlayRollback,
    /// The prompt cases, the newest prompt runs and the size of a run
    /// (ADR `a-prompt-edit-proves-itself`). Only the owner may.
    PromptCases,
    /// Save a prompt case: a new one with no `id`, or a new text of one.
    /// A case keeps its side. It answers with the cases. Only the owner
    /// may.
    PromptCasePut {
        /// The case, or `None` for a new one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// One message to the assistant.
        task: String,
        /// One to five checks of the answer.
        checks: Vec<littleguy_core::skill_gate::Check>,
    },
    /// Delete the prompt case `id`. It answers with the cases. Only the
    /// owner may.
    PromptCaseDelete {
        /// The case.
        id: String,
    },
    /// Draft a case from a reply that the owner marks as wrong. One model
    /// call writes checks for what went wrong. Nothing is saved. Only the
    /// owner may.
    PromptCaseDraft {
        /// The message of the owner. It becomes the task.
        task: String,
        /// The reply that was wrong.
        reply: String,
        /// What was wrong, in the owner's words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// Which words of `text` cover each item of the prompt coach. One model
    /// call quotes, and code checks each quote. Only the owner may (ADR
    /// `the-coach-checks-its-quotes`).
    CoachQuotes {
        /// The charter or the skill, as it stands in the form.
        text: String,
        /// The items, at most eight.
        items: Vec<CoachItem>,
    },
    /// Fit `answer` into `text`. The model writes one edit, and code checks
    /// its limits. Nothing is saved. Only the owner may.
    CoachTidy {
        /// The text, without the answer.
        text: String,
        /// The question.
        ask: String,
        /// The answer of the owner.
        answer: String,
    },
    /// Which corrections the owner gave at least three times in the kept
    /// messages, each with one line for the standing text. One model call
    /// quotes the messages, and code checks each quote. Nothing is saved.
    /// Only the owner may (ADR `a-correction-given-three-times`).
    CoachRepeats {
        /// The standing text as it stands in the form. A line that it holds
        /// does not come back.
        text: String,
        /// The repeats that the owner set aside.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        aside: Vec<littleguy_core::coach::repeats::Aside>,
    },
    /// Start a run of the prompt optimizer. Only the owner may.
    PromptOptimize {
        /// The key of the request. A second request with the same key gets
        /// the first run, also after that run ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<MessageId>,
    },
    /// Measure a system prompt that the owner wrote against the one that
    /// runs now, on the held-out cases (ADR `an-owner-edit-is-measured`).
    /// Nothing is saved. Only the owner may.
    PromptMeasure {
        /// The whole new text of `system`.
        system: String,
        /// The key of the request, as in [`Request::PromptOptimize`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<MessageId>,
    },
    /// One prompt run, with its report and its trials. Only the owner may.
    PromptRun {
        /// The run.
        id: i64,
    },
    /// A one-time link that signs a browser in to the web pages. Only the
    /// owner may.
    UiLink,
    /// Read the config file again, and apply it. Only the owner may.
    Reload,
    /// The text turns of the conversation, oldest first. Only the owner
    /// may.
    History,
    /// How many turns that the assistant sent on its own came after the
    /// seen mark. Only the owner may.
    Unread,
    /// What waits for the owner on each tab of the workspace page, as
    /// counts. Only the owner may.
    TabCounts,
    /// Keep `mark` as the point that the owner saw last, and drop the
    /// kept news that the page showed. Only the owner may.
    MarkSeen {
        /// The mark of the turns that the page showed.
        mark: SeenMark,
        /// The id of the newest kept news row that the page read. The mark
        /// drops each row up to this id. With 0, it drops only the rows
        /// that the mark covers.
        #[serde(default)]
        shown: u64,
    },
    /// The chat thread: its text turns, and the kept news that left the
    /// window. Only the owner may.
    Thread,
    /// The past conversations, newest first: their web and CLI turns
    /// only. Only the owner may.
    Conversations,
    /// One past conversation, read only. Only the owner may.
    Conversation {
        /// The id from the listing.
        id: i64,
    },
    /// The turns of the owner in the past conversations that hold
    /// `words`, newest first, each with a snippet (ADR
    /// `the-owner-finds-a-past-conversation`). It changes nothing. Only the
    /// owner may.
    FindPast {
        /// The phrase to find. Each run of white space counts as one
        /// space, and letters match in either case. It also matches
        /// inside a word.
        words: String,
    },
    /// When in the week the owner wrote in the last `days` days, by local
    /// weekday and hour, and the hours when they never did (ADR
    /// `the-owner-sees-when-they-write`). It changes nothing. Only the
    /// owner may.
    Rhythm {
        /// The days. `None` takes four weeks. Ninety days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// How long the morning brief waited for the owner on each morning
    /// of the last `days` days, and the time that would have it ready
    /// just before them (ADR `the-brief-meets-the-owner`). It changes
    /// nothing. Only the owner may.
    BriefWait {
        /// The days. `None` takes four weeks. Ninety days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// Start a new conversation: the assistant forgets the transcript.
    /// Memory, notes and the workspace stay. Only the owner may.
    NewConversation,
    /// The files of the assistant workspace. Only the owner may.
    Workspace,
    /// One file of the assistant workspace. Only the owner may.
    WorkspaceFile {
        /// The path of the file in the workspace.
        path: String,
    },
    /// The goals and the ideas of the assistant. Only the owner may.
    Plans,
    /// The notes of the assistant. Only the owner may.
    Notes,
    /// The entries that left a memory block, newest first (ADR
    /// `memory-makes-room`). Only the owner may.
    MemoryLeft,
    /// The memory writes from outside text that wait for the owner, oldest
    /// first (ADR `outside-text-is-held-apart`). Only the owner may.
    MemoryHeld,
    /// Keep the held entry `id`: apply its edit, with no labels, when
    /// `digest` is the digest of the entry that the owner read. Only the
    /// owner may.
    MemoryKeep {
        /// The held entry.
        id: i64,
        /// The digest of the entry that the owner read.
        digest: String,
    },
    /// Drop the held entry `id`. The block stays as it is. Only the owner
    /// may.
    MemoryDrop {
        /// The held entry.
        id: i64,
    },
    /// The entries that a newer fact ended in the last 30 days, newest
    /// first (ADR `a-fact-ends-what-it-makes-false`). Only the owner may.
    MemoryEnded,
    /// Write the ended entry `id` into its block again, with its old date.
    /// A newer fact with the same subject and relation ends, and the answer
    /// lists it. Only the owner may.
    MemoryRestore {
        /// The end, from `memory_ended`.
        id: i64,
    },
    /// End the entry `text` of the block `block`, because the owner says that
    /// it is wrong (ADR `the-elder-brain`). It is an exact match. The entry
    /// joins the ended entries, so a restore brings it back. Only the owner
    /// may.
    MemoryEnd {
        /// The label of the block.
        block: String,
        /// The whole entry, with its date and its episode list.
        text: String,
    },
    /// Record that the names `a` and `b` of the memory are one thing: a
    /// merge of two entities (ADR `memory-is-an-entity-graph`). Only the
    /// owner may.
    MemoryMerge {
        /// The first name.
        a: String,
        /// The second name.
        b: String,
    },
    /// End each merge of the entity `name`. Only the owner may.
    MemoryUnmerge {
        /// The name.
        name: String,
    },
    /// The SQL profile of this process: the time of each statement and
    /// store call, the slow ones and the query plans (ADR sql-profiling).
    /// It holds no row value. Only the owner may.
    SqlProfile,
    /// What the assistant spent on models since `since_ms`, one row for
    /// each model, from the cost ledger (ADR spend-of-an-agent). The ledger
    /// keeps the runs of `[runs] keep_days`, so an older window comes back
    /// short. Only the owner may.
    Spend {
        /// The start of the window, in milliseconds since the Unix epoch.
        since_ms: i64,
    },
    /// What wakes the assistant in the next `hours`: the wakes that it
    /// booked, the goal checks, the brief slots and the armed heartbeat,
    /// the soonest first (ADR `the-owner-looks-ahead`). It changes
    /// nothing. Only the owner may.
    Ahead {
        /// The window in hours. `None` takes two days. Seven days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hours: Option<u32>,
    },
    /// What the assistant did on its own in the last `hours`: a tally of
    /// each kind of tick, and the newest ticks of the tick log, newest
    /// first (ADR `the-owner-looks-back`). It changes nothing. Only the
    /// owner may.
    Lately {
        /// The window in hours. `None` takes one day. Seven days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hours: Option<u32>,
    },
    /// What each of the last `days` local days cost, beside the ticks
    /// that ran on their own that day (ADR `the-owner-reads-the-diary`).
    /// It changes nothing. Only the owner may.
    Diary {
        /// The days. `None` takes a week. Thirty days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// Search the memory of the assistant by meaning, as its `recall`
    /// tool does, and change nothing (ADR 0061). Only the owner may.
    Recall {
        /// What to look for.
        query: String,
        /// What to search: `facts`, `episodes`, `notes`, `ideas`,
        /// `goals`, `skills`, `scripts`, `findings`, `pages` or `all`.
        /// `None` searches all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        what: Option<String>,
        /// The most hits. `None` takes the tool's default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        /// Search the memory as it was then: an RFC 3339 time or a date.
        /// `now` searches only what is current. `None` searches every
        /// time.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        as_of: Option<String>,
    },
    /// The health of the memory store: counts, sizes, call latency,
    /// errors and the hourly samples (ADR `memory-health`). Only the owner
    /// may.
    MemoryHealth,
    /// The newest nodes of one label of the memory graph, read only (ADR
    /// `memory-health`). Only the owner may.
    MemoryNodes {
        /// The label, such as `Fact` or `Episode`.
        label: String,
        /// The most nodes. `None` takes 50.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
    },
    /// One node of the memory graph, with its versions and its edges, read
    /// only (ADR `memory-health`). Only the owner may.
    MemoryNode {
        /// The node id.
        id: u64,
    },
    /// The disk of the assistant: its free space, its Rust build folders
    /// and its sweeps (ADR `old-builds-leave-the-disk`). Only the owner may.
    Disk,
    /// Sweeps the Rust build folders now, under the rules of the hourly
    /// sweep, or every idle build with `scope: "idle"`. It answers the
    /// disk at once, while the sweep runs. Only the owner may.
    DiskSweep {
        /// What the sweep removes. `stale` when left out.
        #[serde(default)]
        scope: crate::disk::SweepScope,
    },
    /// The skills of the skills folder and the drafts of the assistant.
    /// Only the owner may.
    Skills,
    /// Which kept skills the message ops of the last `days` days loaded,
    /// and which ones only sat on the shelf (ADR
    /// `the-owner-sees-which-skills-earn-their-place`). It changes
    /// nothing. Only the owner may.
    Shelf {
        /// The days. `None` takes four weeks. Ninety days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// The reversibility counters of the assistant: each tool call that ran
    /// in shadow, and what the gate of `enforce` would have asked or denied
    /// (ADR `write-reversibility-in-shadow`). It changes nothing. Only the
    /// owner may.
    Reversibility,
    /// Trust the class of `tool` again. The engine stops trusting it when
    /// the tool did more than its class says (ADR `the-owner-undoes-a-step`).
    /// Only the owner may.
    ReversibilityClear {
        /// The tool.
        tool: String,
    },
    /// The reflexes of the assistant, and whether each one changes what the
    /// assistant does (ADR `a-reflex-answers-a-move`). Only the owner may.
    Reflexes,
    /// Turn the switch of one reflex. Only the owner may.
    SetReflex {
        /// The name of the reflex.
        name: String,
        /// The new position. `measured` starts its numbers again from zero.
        switch: littleguy_core::reflex_verdict::Switch,
    },
    /// Run one reflex over the past calls. It changes nothing. Only the
    /// owner may.
    TryReflex {
        /// The name of the reflex.
        name: String,
    },
    /// Run the reflexes of a skill that waits over the past calls. It
    /// changes nothing. Only the owner may.
    TryDraftReflexes {
        /// The number of the draft.
        draft: i64,
    },
    /// The pages that `web_fetch` read in the last `days` days, host by
    /// host, and whether the thin ones call for a browser (ADR
    /// `the-owner-sees-what-the-assistant-reads`). It changes nothing.
    /// Only the owner may.
    Sources {
        /// The days. `None` takes two weeks. Ninety days at most.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// The clusters of the skills that do the same thing, and the
    /// categories over their cap. It reads only. Only the owner may (ADR
    /// `skills-consolidate-before-accept`).
    SkillConsolidation,
    /// Write the draft `draft` as a `SKILL.md`. Only the owner may.
    ///
    /// A draft whose evals did not find a gain needs `anyway`: one that
    /// still measures, one that the evals could not measure, and one that
    /// the gate closed as `no_gain` (ADR `a-skill-proves-its-gain`).
    AcceptSkill {
        /// The draft.
        draft: i64,
        /// Accept it without a gain.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        anyway: bool,
        /// The flags of the vet that the owner clears, by label, such as
        /// `reads_secret@3` (ADR `a-skill-is-vetted-for-its-use`). A
        /// flagged draft is accepted only when this names each flag.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear_flags: Vec<String>,
    },
    /// Run the kept evals of the accepted skill `skill` again, or of every
    /// skill that keeps evals when it is `None`, for `reason`, such as
    /// "routing changed" (ADR `a-skill-proves-its-gain`). It answers with
    /// the skills listing. Only the owner may.
    RerunSkillEvals {
        /// The skill, or every skill.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill: Option<String>,
        /// Why, for the log.
        reason: String,
    },
    /// Run the evals of the waiting draft `draft` again, for `reason`,
    /// such as after a run that ended unmeasured (ADR
    /// `a-skill-proves-its-gain`). It answers with the skills listing. Only
    /// the owner may.
    RerunDraftEvals {
        /// The draft.
        draft: i64,
        /// Why, for the log.
        reason: String,
    },
    /// Keep the waiting variant `draft` as a new skill under the name that
    /// the assistant gave it, not as a revision of the skill that it
    /// overlaps (ADR `skills-consolidate-before-accept`). Its evals run
    /// again. Only the owner may.
    KeepSkillApart {
        /// The draft.
        draft: i64,
    },
    /// Decline the draft `draft`. Only the owner may.
    DeclineSkill {
        /// The draft.
        draft: i64,
    },
    /// Keep the kept skills of the cluster `digest` apart: no merge of them
    /// is proposed again until one of them changes (ADR
    /// `skills-consolidate-before-accept`). Only the owner may.
    DeclineSkillMerge {
        /// The digest of the cluster, or of an open ask that no draft
        /// answers, from `skill_consolidation`.
        digest: String,
    },
    /// Ask the assistant to merge kept skills of several agents into one
    /// skill of this agent (ADR `skills-consolidate-before-accept`). zerg
    /// sends the source texts, records and kept cases. `list_plans` lists
    /// the ask in `merges_due`, and the merged draft waits for the owner
    /// like any merge. A retry with the same `key` keeps one ask, also
    /// after the owner accepted its merge. It answers with the skills
    /// listing. Only the owner may.
    ProposeMerge {
        /// The key of the call, such as the digest of the cluster in zerg.
        /// It has no control character.
        key: String,
        /// The skills to merge, 2 to 8.
        sources: Vec<OutsideSource>,
    },
    /// Write a skill that the owner wrote as a `SKILL.md` (ADR 0067). It
    /// refuses a name that a skill has, unless `replace` is set. Only the
    /// owner may.
    AddSkill {
        /// The name that the model loads it by.
        name: String,
        /// When to load it, on one line.
        description: String,
        /// The know-how, in markdown.
        body: String,
        /// Write over a skill of that name. Its old file goes to the
        /// retired folder first.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace: bool,
    },
    /// Move the skill `name` to the retired folder. Only the owner may.
    RetireSkill {
        /// The skill.
        name: String,
    },
    /// Vet each kept skill and script now, or the one named `name`, and
    /// answer with each verdict (ADR `a-skill-is-vetted-for-its-use`). A
    /// dry run: no listing shows these vets, and no item changes. Only
    /// the cost of the calls is kept. Only the owner may.
    VetKept {
        /// One skill or script, or every kept item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The metaskill of the agent: the guide that a task skill is written
    /// from (ADR `a-metaskill-writes-the-skill`). Only the owner may.
    Metaskill,
    /// Write `text` as the metaskill, after its check. The last version
    /// goes to the retired folder. Answers with the skills listing, or
    /// with each problem of a refused text. Only the owner may.
    SetMetaskill {
        /// The whole text: a `# ` title, then the six sections.
        text: String,
    },
    /// Accept or decline the edit `id` of the metaskill that the agent
    /// proposed (ADR `a-metaskill-writes-the-skill`). An accept writes the
    /// edited metaskill, and the last version goes to the retired folder.
    /// It needs a gain, or `anyway`. Answers with the skills listing. Only
    /// the owner may.
    DecideMetaskillEdit {
        /// The edit.
        id: i64,
        /// Accept it, or decline it.
        accept: bool,
        /// Accept an edit whose evals showed no gain, or did not run.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        anyway: bool,
    },
    /// Compare the skill modes on the kept eval cases of every skill (ADR
    /// `a-metaskill-writes-the-skill`): the shelf of procedure skills
    /// against task skills from the metaskill with no procedure skills.
    /// The trials run read-only and count against the daily cap. A
    /// comparison that is open already is not queued again. Answers with
    /// the skills listing. Only the owner may.
    CompareSkillModes,
    /// Run evals of the lesson draft `lesson` of zerg (ADR
    /// `lessons-prove-their-gain`). The trials of both arms read the same
    /// skills. Each MCP call of a `with` trial carries `with_meta` in its
    /// `_meta`, and each of a `without` trial `without_meta`. The gateway
    /// of zerg serves the lesson by them. lg never reads them. A new run
    /// of a lesson supersedes its open run. Answers with
    /// [`Response::LessonEvals`]. Only the owner may.
    RunLessonEvals {
        /// zerg's key of the lesson draft: 1 to 64 bytes of `[a-z0-9-]`.
        lesson: String,
        /// What the agent did before the lesson, and what changes with it.
        null_hypothesis: String,
        /// The eval cases, as `propose_skill` takes them.
        evals: Vec<littleguy_core::skill_gate::EvalCase>,
        /// The `_meta` fields of each MCP `tools/call` of a `with` trial.
        #[serde(default)]
        with_meta: BTreeMap<String, String>,
        /// The `_meta` fields of each MCP `tools/call` of a `without` trial.
        #[serde(default)]
        without_meta: BTreeMap<String, String>,
        /// Why, for the log.
        reason: String,
    },
    /// The eval runs of the lesson draft `lesson` of zerg, newest first
    /// (ADR `lessons-prove-their-gain`). It changes nothing. Answers with
    /// [`Response::LessonEvals`]. Only the owner may.
    LessonEvals {
        /// zerg's key of the lesson draft.
        lesson: String,
    },
    /// Supersede the open eval run of the lesson draft `lesson` of zerg
    /// (ADR `lessons-prove-their-gain`). Answers with
    /// [`Response::LessonEvals`] after the change. A lesson with no run
    /// answers with no runs. Only the owner may.
    CancelLessonEvals {
        /// zerg's key of the lesson draft.
        lesson: String,
    },
    /// The test cases that littleguy made from past messages of the owner
    /// (ADR `skill-cases-come-from-real-work`). It changes nothing. Answers
    /// with [`Response::SessionCases`]. Only the owner may.
    SessionCases {
        /// The skill, or every skill and draft.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Give the session case `id` another task and other checks. Its next
    /// runs take them. Answers with every session case. Only the owner may.
    EditSessionCase {
        /// The case.
        id: littleguy_core::SessionCaseId,
        /// One message to the agent.
        task: String,
        /// The checks of the answer.
        checks: Vec<littleguy_core::skill_gate::Check>,
    },
    /// Drop the session case `id`. Its message never gives that skill
    /// another case. Answers with every session case. Only the owner may.
    DropSessionCase {
        /// The case.
        id: littleguy_core::SessionCaseId,
    },
    /// What a run that improves each kept skill would learn from and cost,
    /// and the newest runs (ADR `a-kept-skill-improves`). It changes
    /// nothing. Only the owner may.
    SkillImprovements {
        /// The skill, or every kept skill.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Start a run that improves the kept skill `name`. Its winner waits as
    /// a draft. Answers with [`Response::PromptRunQueued`], and
    /// [`Request::PromptRun`] shows the run. Only the owner may.
    ImproveSkill {
        /// The skill.
        name: String,
        /// The key of the request, as in [`Request::PromptOptimize`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<MessageId>,
    },
    /// The patches of the assistant (ADR 0042). Only the owner may.
    Patches,
    /// Open the waiting patch `id` as a draft PR, when its digest is
    /// `digest`: the digest of the diff that the owner read. Only the owner
    /// may.
    OpenPatch {
        /// The patch.
        id: i64,
        /// The digest of the patch that the owner read.
        digest: String,
    },
    /// Decline the waiting patch `id`. Only the owner may.
    DeclinePatch {
        /// The patch.
        id: i64,
        /// Why, for the assistant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The mutant runs of the coding projects, newest first, of `project`
    /// or of each project: the no-gain log (ADR `a-test-proves-its-kills`).
    /// Only the owner may.
    MutantRuns {
        /// The project, or each project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Open the branch of the mutant run `id` as a PR, though the
    /// gate found no gain. Only the newest run of a branch opens, and only
    /// when it ended `no_gain`. Only the owner may.
    OpenMutantBranch {
        /// The run.
        id: i64,
    },
    /// The saved scripts of the assistant, the drafts that wait and the run
    /// log (ADR 0046). Only the owner may.
    Scripts,
    /// Accept the waiting draft `id`, when its digest is `digest`: the
    /// digest of the draft that the owner read. Only the owner may.
    AcceptScript {
        /// The draft.
        id: i64,
        /// The digest of the draft that the owner read, in hex, upper or
        /// lower case.
        digest: String,
        /// The label of each flag of its vet that the owner accepts all
        /// the same (ADR `a-skill-is-vetted-for-its-use`). A flagged draft
        /// needs each one.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clear_flags: Vec<String>,
    },
    /// Decline the waiting draft `id`. Only the owner may.
    DeclineScript {
        /// The draft.
        id: i64,
    },
    /// Retire the accepted script `name`: its file moves to the retired
    /// folder, and `run_script` refuses it. Only the owner may.
    RetireScript {
        /// The script.
        name: String,
        /// The SHA-256 of the script that the owner means to retire, in
        /// hex, upper or lower case. When it is set, a script with another hash
        /// stays.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    /// Write a script that the owner wrote, or that the owner accepted
    /// elsewhere, as an accepted script (ADR `the-owner-adds-a-script`).
    /// It skips the draft: the owner already read the code. Only the owner
    /// may.
    AddScript {
        /// The name that `run_script` takes.
        name: String,
        /// The sandbox runtime, such as `python3`.
        runtime: String,
        /// What it does, and what its arguments and stdin are.
        description: String,
        /// The program. The daemon writes these exact bytes.
        code: String,
        /// The SHA-256 of the accepted script that this one replaces, in
        /// hex, upper or lower case. When it is absent, the daemon refuses a name
        /// that a script has. When it is set, the daemon refuses unless the
        /// script of the name has this hash.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replace: Option<String>,
    },
    /// Accept a proposed goal, or decline it, drop an active goal, drop an
    /// open or answered idea, or reopen an answered idea. Only the owner
    /// may.
    Decide {
        /// What to do.
        decision: PlanDecision,
        /// The goal or the idea.
        id: i64,
    },
}

/// One skill of the skills folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    /// The name that the model loads it by.
    pub name: String,
    /// When to load it.
    pub description: String,
    /// The know-how, in markdown.
    pub body: String,
    /// Who wrote it, when the file says.
    pub author: Option<String>,
    /// The `SKILL.md` file.
    pub path: String,
    /// The model and the cases that last showed its gain, if a run did.
    /// An older daemon sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validated: Option<SkillValidation>,
    /// The vet of its kept text: the newest vet of its own digest, from an
    /// add of the owner or zerg or an accepted draft, or for a skill of the
    /// assistant the vet of its accepted draft (ADR
    /// `a-skill-is-vetted-for-its-use`).
    /// An add is never refused, so a flag here only asks the owner to read
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vet: Option<VetEntry>,
    /// The record of its structure, when the store keeps one. zerg scores
    /// the overlap of skills across agents with it (ADR
    /// `skills-consolidate-before-accept`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<littleguy_core::skill_overlap::Record>,
    /// Its kept eval cases, when it keeps evals. A merge across agents
    /// measures the merged skill on them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_cases: Vec<littleguy_core::skill_gate::EvalCase>,
    /// The mean of its own kept run, the floor of its cases in a merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_mean: Option<u32>,
    /// The kept skills that its text absorbed, when an accepted merge
    /// wrote it. zerg offers to demote their shared copies when the owner
    /// promotes the merge (ADR `skills-consolidate-before-accept`). An
    /// owner add over the merge, or an older daemon, sends none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_from: Vec<MergedSource>,
}

/// One kept skill that an accepted merge absorbed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedSource {
    /// Its name on the agent that kept it.
    pub name: String,
    /// The agent that kept it, for a merge across agents. `None` for a
    /// skill of this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// One kept skill of another agent, or of this one, that a merge across
/// agents absorbs (ADR `skills-consolidate-before-accept`). zerg sends it
/// with `propose_merge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutsideSource {
    /// The agent that keeps it.
    pub agent: String,
    /// Its name on that agent.
    pub name: String,
    /// When to load it.
    pub description: String,
    /// The know-how, in markdown.
    pub body: String,
    /// The record of its structure.
    pub record: littleguy_core::skill_overlap::Record,
    /// The mean of its kept run on that agent, the floor of its cases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_mean: Option<u32>,
    /// Its kept eval cases, 1 to 5. A source with none adds no case.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<littleguy_core::skill_gate::EvalCase>,
    /// Whether it is a kept skill of this agent, so that an accept of the
    /// merge retires it here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here: bool,
}

/// The run that last showed the gain of a kept skill (ADR
/// `skills-consolidate-before-accept`). The owner sees it, the model does
/// not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillValidation {
    /// The model of its trials.
    pub model: String,
    /// When it ended, in epoch milliseconds.
    pub at_ms: i64,
    /// Whether the kept cases differ from the cases of that run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cases_changed: bool,
    /// Whether the text of the skill differs from the text that the run
    /// measured, such as after an edit of the owner or a script refresh.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text_changed: bool,
}

impl SkillValidation {
    /// What the owner reads of `validated` when the trials run on
    /// `current`, and whether it holds: a skill is validated only on the
    /// model of its last gain.
    #[must_use]
    pub fn note(validated: Option<&Self>, current: Option<&str>) -> (String, bool) {
        match (validated, current) {
            (Some(validated), Some(current)) if validated.model != current => (
                format!(
                    "not validated on {current}: last validated on {}",
                    validated.model
                ),
                false,
            ),
            (Some(validated), _) if validated.text_changed => (
                format!(
                    "not validated: its text changed since it was validated on {}",
                    validated.model
                ),
                false,
            ),
            (Some(validated), _) => {
                let changed = if validated.cases_changed {
                    ", before its cases changed"
                } else {
                    ""
                };
                (
                    format!("validated on {}{changed}", validated.model),
                    !validated.cases_changed,
                )
            }
            (None, Some(current)) => (format!("not validated on {current}"), false),
            (None, None) => (String::from("not validated"), false),
        }
    }
}

/// A `SKILL.md` that does not load, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidSkill {
    /// The file.
    pub path: String,
    /// Why it does not load.
    pub reason: String,
}

/// One trial of an eval run (ADR `a-skill-proves-its-gain`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialEntry {
    /// The score, from 0 to 1000.
    pub score: u32,
    /// The exit status of `lg run`, or -1 when it did not start or end.
    pub status: i32,
    /// The tool rounds, when the trial said.
    #[serde(default)]
    pub rounds: Option<u64>,
    /// The tokens, when the trial said.
    #[serde(default)]
    pub tokens: Option<u64>,
    /// How long it took, in milliseconds.
    pub ms: u64,
    /// Whether it loaded the measured skill: `not_seen`, `requested` or
    /// `succeeded`. Absent when nobody knows. No verdict reads it (ADR
    /// `a-trial-says-whether-it-loaded-the-skill`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_load: Option<String>,
}

/// The trials of one eval case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseTrials {
    /// The trials with the skill.
    pub with: Vec<TrialEntry>,
    /// The trials without it.
    pub without: Vec<TrialEntry>,
}

/// One item that the prompt coach looks for in a text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoachItem {
    /// The name of the item, such as `sources`.
    pub id: String,
    /// The question that the item answers.
    pub ask: String,
}

/// The words of a text that cover one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoachQuote {
    /// The item.
    pub id: String,
    /// The words. The text holds them, up to white space and the form of
    /// quotation marks and dashes.
    pub quote: String,
}

/// One edit that the coach offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoachEdit {
    /// The passage, which the text holds exactly once.
    pub replace: String,
    /// The new words.
    pub with: String,
}

/// One prompt case (ADR `a-prompt-edit-proves-itself`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptCaseEntry {
    /// The case.
    pub id: String,
    /// The task.
    pub task: String,
    /// The checks of the answer.
    pub checks: Vec<littleguy_core::skill_gate::Check>,
    /// `train` or `held_out`. It never changes.
    pub side: String,
    /// `owner`, `reply` or `skill <name>`.
    pub source: String,
    /// A case of a skill is read-only here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

/// One run of the prompt optimizer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptRunEntry {
    /// Its number.
    pub id: i64,
    /// `optimize`, `check`, `measure` or `improve`.
    pub kind: String,
    /// The skill that an `improve` run edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    /// Why it ran, such as `owner` or `model changed`.
    pub reason: String,
    /// `queued`, `running`, `gain`, `trim`, `no_gain` or `unmeasured`.
    pub state: String,
    /// The trials per arm per case.
    pub trials: u32,
    /// How far a case mean must move to count, where a full score is
    /// 1000.
    pub margin: u32,
    /// The most edits of the run.
    pub k: u32,
    /// Why it ended as it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The overlay version that it stored for the owner, or the draft of an
    /// `improve` run, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// When it was queued, in ms.
    pub created_ms: i64,
    /// When it ended, in ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<i64>,
}

/// One trial of a prompt run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptTrialEntry {
    /// The case in the run, `k<n>`.
    pub case_id: String,
    /// `base`, `active` or `c<n>`.
    pub arm: String,
    /// `train` or `held_out`.
    pub side: String,
    /// The round.
    pub round: u32,
    /// The score, from 0 to 1000.
    pub score: u32,
    /// The exit status of `lg run`.
    pub status: i32,
    /// How long it took, in ms.
    pub ms: u64,
}

/// The size of the next prompt run, shown before a start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptEstimate {
    /// The train cases.
    pub train: u32,
    /// The held-out cases.
    pub held_out: u32,
    /// The most trials of the run: the train trials of the base and each
    /// edit, and the held-out trials of the base and two edits.
    pub trials: u64,
    /// The mean cost of a recent trial, in millionths of a US dollar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_trial_usd_micros: Option<u64>,
    /// `[refine.optimize] max_trials`, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_trials: Option<u32>,
    /// Why a run cannot start yet, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// The trials of a measure: the held-out trials of two texts.
    #[serde(default)]
    pub measure_trials: u64,
    /// Why a measure cannot start yet, if it cannot. It needs held-out
    /// cases only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure_blocked: Option<String>,
}

/// One eval run of a skill or a draft (ADR `a-skill-proves-its-gain`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalRunEntry {
    /// Its number.
    pub id: i64,
    /// `draft`, `skill`, `modes`, `metaskill` or `lesson`.
    pub subject: String,
    /// The draft, for a run of a draft.
    #[serde(default)]
    pub draft: Option<i64>,
    /// The skill.
    pub name: String,
    /// Why it ran, such as `drafted` or `model changed`.
    pub reason: String,
    /// `queued`, `running`, `gain`, `no_gain`, `unmeasured` or `off`.
    pub state: String,
    /// The trials per arm per case that it asked.
    pub trials: u32,
    /// How far one trial with the skill may fall below the mean without
    /// it, where a full score is 1000.
    pub margin: u32,
    /// The mean with the skill, from 0 to 1000.
    #[serde(default)]
    pub with_mean: Option<u32>,
    /// The mean without it.
    #[serde(default)]
    pub without_mean: Option<u32>,
    /// Why it waits or did not measure.
    #[serde(default)]
    pub note: Option<String>,
    /// When it was queued, in epoch milliseconds.
    pub created_ms: i64,
    /// When it ended.
    #[serde(default)]
    pub finished_ms: Option<i64>,
    /// The cases that it ran, in order.
    #[serde(default)]
    pub evals: Vec<littleguy_core::skill_gate::EvalCase>,
    /// For a run of a draft, the status of the draft now: `draft`,
    /// `accepted`, `declined` or `no_gain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_status: Option<String>,
    /// For a run of a variant, the name that it takes when the owner keeps
    /// it apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeps_apart_as: Option<String>,
    /// The cases from past messages of the owner that it ran after `evals`
    /// (ADR `skill-cases-come-from-real-work`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_evals: Vec<littleguy_core::skill_gate::EvalCase>,
    /// For a gain, which cases show it: `real` when the cases from past
    /// messages do too, and `author` when only the author of the skill
    /// tested it. An older run and an older daemon send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// The trials of each case, in the order of `evals` and then of
    /// `session_evals`.
    #[serde(default)]
    pub cases: Vec<CaseTrials>,
}

/// One test case from a past message of the owner (ADR
/// `skill-cases-come-from-real-work`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaseEntry {
    /// Its number.
    pub id: littleguy_core::SessionCaseId,
    /// The skill that it tests.
    pub skill: String,
    /// The draft, for a case of a skill that waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<i64>,
    /// `correction` when the owner corrected the reply, and `accepted` when
    /// they went on.
    pub kind: String,
    /// `train` or `held_out`. An edit of the skill never sees a held-out
    /// case.
    pub side: String,
    /// One message to the agent.
    pub task: String,
    /// The checks of the answer.
    pub checks: Vec<littleguy_core::skill_gate::Check>,
    /// The words that corrected the reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// When it joined, in epoch milliseconds.
    pub created_ms: i64,
}

/// What a run that improves one kept skill would learn from and cost (ADR
/// `a-kept-skill-improves`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillImproveEntry {
    /// The skill.
    pub name: String,
    /// The cases from past messages that a run learns from.
    pub train: u32,
    /// The cases from past messages that judge it.
    pub held_out: u32,
    /// The corrections of the owner since the last run. They say when a run
    /// is worth its cost.
    pub new_corrections: u32,
    /// Whether the correction count starts at a previous run of this skill.
    #[serde(default)]
    pub has_run: bool,
    /// The most trials of a run.
    pub trials: u64,
    /// The bound of `[skills.improve] max_trials`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_trials: Option<u32>,
    /// The mean cost of a recent trial, in micro dollars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_trial_usd_micros: Option<u64>,
    /// Why a run cannot start now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// How many of the newest runs each held-out case judged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<CaseUse>,
}

/// How often one case from a past message judged a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseUse {
    /// The case.
    pub case: littleguy_core::SessionCaseId,
    /// The runs.
    pub runs: u32,
}

/// How the gate stands (ADR `a-skill-proves-its-gain`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalGate {
    /// Whether the daemon runs the evals.
    pub on: bool,
    /// Trials per arm per case.
    pub trials: u32,
    /// The margin, where a full score is 1000.
    pub margin: u32,
    /// The trials that started in the last day.
    pub trials_today: u32,
    /// The trials that may start in one day.
    pub daily_trials: u32,
    /// The finished runs of drafts that ended `no_gain`.
    pub fired: u32,
    /// The finished runs of drafts.
    pub finished: u32,
    /// The model that the trials run on now. A kept skill whose
    /// validation names another model is not validated on it. An older
    /// daemon sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The owner labels of each version of the vet prompt, the newest
    /// first (ADR `a-skill-is-vetted-for-its-use`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vet_labels: Vec<VetLabelsEntry>,
}

/// The metaskill of the agent (ADR `a-metaskill-writes-the-skill`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaskillEntry {
    /// The text of the file, or the starting text with no file.
    pub text: String,
    /// Whether it is the starting text that lg ships.
    pub shipped: bool,
    /// The digest of the text in use, which names its version.
    pub digest: String,
    /// The problems of a file that the check refuses. The agent then uses
    /// the starting text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// The headings of the six sections, in their order.
    pub sections: Vec<String>,
    /// The most characters in one section.
    pub max_section_chars: usize,
    /// The mode of `[skills]`: `shelf`, or `metaskill` when the metaskill
    /// writes a skill for each task.
    #[serde(default = "shelf_mode")]
    pub mode: String,
    /// The newest task skills that the metaskill wrote, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_skills: Vec<TaskSkillEntry>,
    /// The newest edits that the agent proposed, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<MetaskillEditEntry>,
    /// The newest comparison of the skill modes, if the owner asked for
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<ModeComparison>,
    /// The skills that a comparison drops from the metaskill arm: each
    /// kept skill whose accepted draft named the scope `procedure`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub procedure_skills: Vec<String>,
}

/// A comparison of the skill modes (ADR `a-metaskill-writes-the-skill`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeComparison {
    /// Its eval run.
    pub run: i64,
    /// `queued`, `running`, `gain` when the metaskill beat the shelf,
    /// `no_gain`, `unmeasured` or `off`.
    pub state: String,
    /// The mean of the trials with task skills, of 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metaskill_mean: Option<u32>,
    /// The mean of the trials with the shelf, of 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shelf_mean: Option<u32>,
    /// The counts of the cases, or why it did not measure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Each case with its means so far.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<ModeCase>,
    /// When the owner asked, in Unix milliseconds.
    pub created_ms: i64,
    /// When it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<i64>,
}

/// One case of a comparison of the skill modes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeCase {
    /// The task.
    pub task: String,
    /// The mean of its trials with task skills, of 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metaskill_mean: Option<u32>,
    /// The mean of its trials with the shelf, of 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shelf_mean: Option<u32>,
}

/// One edit of the metaskill that the agent proposed (ADR
/// `a-metaskill-writes-the-skill`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaskillEditEntry {
    /// Its number.
    pub id: i64,
    /// The heading of its section.
    pub section: String,
    /// The new text of the section.
    pub body: String,
    /// What the task skills did before, and what concretely changes.
    pub null_hypothesis: String,
    /// `draft` while it waits, then `accepted`, `declined`, `no_gain`,
    /// `stale` or `replaced`.
    pub status: String,
    /// The state of its eval run: `queued`, `running`, `gain`, `no_gain`,
    /// `unmeasured` or `off`. `None` before a run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// The mean of the trials with the edit, of 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with_mean: Option<u32>,
    /// The mean of the trials without it, of 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without_mean: Option<u32>,
    /// The counts of the cases, or why the run did not measure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When it came, in Unix milliseconds.
    pub created_ms: i64,
}

/// The mode of a metaskill entry from a daemon that sends none.
fn shelf_mode() -> String {
    String::from("shelf")
}

/// One task skill that the metaskill wrote (ADR
/// `a-metaskill-writes-the-skill`). It was read in one turn and dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSkillEntry {
    /// Its number.
    pub id: i64,
    /// `gate` when the gate asked for it, `tool` when the assistant did.
    pub source: String,
    /// The digest of the metaskill that wrote it.
    pub metaskill: String,
    /// The text of the skill.
    pub text: String,
    /// The outcome of its turn: `answered`, `no_answer`, `waiting` or
    /// `failed`. `None` until the turn ends, and for a tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// The model that wrote it.
    pub model: String,
    /// The cost of the call in micro dollars, or `None` with no price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd_micros: Option<u64>,
    /// When it was written, in Unix milliseconds.
    pub at_ms: i64,
}

/// The dry-run vet of one kept skill or script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptVetEntry {
    /// `skill` or `script`.
    pub subject: String,
    /// Its name.
    pub name: String,
    /// The vet of its text now.
    pub vet: VetEntry,
}

/// One risky path of two or three kept items (ADR
/// `a-skill-is-vetted-for-its-use`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainEntry {
    /// Each item of the path, in order.
    pub steps: Vec<ChainStep>,
}

impl ChainEntry {
    /// The path in one line, such as `skill deploy (reads_secret@3) ->
    /// script post (sends_out@2)`.
    #[must_use]
    pub fn words(&self) -> String {
        self.steps
            .iter()
            .map(|step| format!("{} {} ({})", step.subject, step.name, step.ops.join(", ")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

/// One item of a chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainStep {
    /// `skill` or `script`.
    pub subject: String,
    /// Its name.
    pub name: String,
    /// The operations of its vet that link it, by label, such as
    /// `reads_secret@3`.
    pub ops: Vec<String>,
}

/// The owner labels of one version of the vet prompt. The two rates stay
/// apart, because they have different causes and costs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VetLabelsEntry {
    /// The version of the vet prompt, such as `vet-1`.
    pub prompt: String,
    /// The drafts whose vet flagged.
    pub flags: u32,
    /// The flagged drafts that the owner accepted all the same: false
    /// positives.
    pub cleared: u32,
    /// The drafts whose vet cleared or noted.
    pub passed: u32,
    /// The passed drafts that the owner declined: possible misses.
    pub declined: u32,
}

impl VetLabelsEntry {
    /// The two rates in words, such as `vet-1: the owner cleared 1 of 4
    /// flags, and declined 0 of 9 passed drafts`.
    #[must_use]
    pub fn words(&self) -> String {
        format!(
            "{}: the owner cleared {} of {} flags, and declined {} of {} passed drafts",
            self.prompt, self.cleared, self.flags, self.declined, self.passed
        )
    }
}

/// A skill that the assistant drafted, which waits for the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDraftEntry {
    /// Its number.
    pub id: i64,
    /// The name that the model would load it by.
    pub name: String,
    /// When to load it.
    pub description: String,
    /// The know-how, in markdown.
    pub body: String,
    /// When it was drafted, in epoch milliseconds.
    pub created_ms: i64,
    /// Whether a skill of that name exists, so that accepting replaces it.
    pub revises: bool,
    /// What the assistant did before the skill, and what changes with it.
    #[serde(default)]
    pub null_hypothesis: String,
    /// The newest eval run of the draft, with its trials.
    #[serde(default)]
    pub evals: Option<EvalRunEntry>,
    /// What the skill does, as JSON: trigger, steps, check and boundary
    /// (ADR `skills-consolidate-before-accept`). Empty for a draft from
    /// before it.
    #[serde(default)]
    pub record: String,
    /// The kept skill that this draft overlaps, and so revises. Empty for
    /// a skill of its own.
    #[serde(default)]
    pub variant_of: String,
    /// The name that the assistant gave a variant. "Keep as a new skill"
    /// gives it back.
    #[serde(default)]
    pub proposed_name: String,
    /// The changes of a variant against the skill that it revises, by
    /// section.
    #[serde(default)]
    pub variant_diff: Vec<SectionChange>,
    /// The vet of the draft as it reads now (ADR
    /// `a-skill-is-vetted-for-its-use`). `None` before it ran, and from
    /// an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vet: Option<VetEntry>,
}

/// The vet of a draft (ADR `a-skill-is-vetted-for-its-use`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VetEntry {
    /// `clear`, `note` or `flag`.
    pub verdict: String,
    /// Each operation that the rules listed, then each that the model
    /// added, with the answer of the model.
    #[serde(default)]
    pub ops: Vec<VetOpEntry>,
    /// The label of each operation that flags. An accept names each one.
    #[serde(default)]
    pub flags: Vec<String>,
    /// Why the vet flagged with no usable answer, such as a failed call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The model of the vet call, or empty when no call ran.
    #[serde(default)]
    pub model: String,
    /// When the vet ran, in epoch milliseconds.
    pub at_ms: i64,
}

/// One operation of a vet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VetOpEntry {
    /// The kind, such as `reads_secret`.
    pub kind: String,
    /// The line of the vetted text: for a skill its description, then its
    /// body, and for a script its code.
    pub line: usize,
    /// The words that the rule matched, or that the model named.
    pub matched: String,
    /// Whether the model added it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub added: bool,
    /// `low`, `medium` or `high`, or `None` when the model gave no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    /// Why the declared use needs it, in the words of the model.
    #[serde(default)]
    pub justification: String,
    /// Whether the justification names the declared task.
    #[serde(default)]
    pub specific: bool,
    /// Whether it flags: no answer, a committed high, or no specific
    /// justification.
    #[serde(default)]
    pub flags: bool,
}

/// One section of a skill, compared with the same section of another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionChange {
    /// The heading of the section, or empty for the text before the first
    /// heading.
    pub heading: String,
    /// `same`, `changed`, `added` or `removed`.
    pub change: String,
    /// The text of the kept skill.
    #[serde(default)]
    pub old: String,
    /// The text of the draft.
    #[serde(default)]
    pub new: String,
}

/// The consolidation of the skills (ADR
/// `skills-consolidate-before-accept`): the clusters of skills that do the
/// same thing, and the categories over their cap.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillConsolidation {
    /// Whether the gates run.
    pub on: bool,
    /// The overlap, from 0 to 1000, that every two skills of a cluster have
    /// at least.
    pub cluster_at: u32,
    /// The members that a cluster needs before a merge.
    pub cluster_min: u32,
    /// The kept skills of one category before it is over its cap.
    pub per_category: u32,
    /// Each cluster of two or more, the largest first.
    #[serde(default)]
    pub clusters: Vec<SkillCluster>,
    /// Each category with more kept skills than `per_category`.
    #[serde(default)]
    pub over_cap: Vec<CategoryCount>,
    /// The kept skills with no record, which no cluster can count yet.
    #[serde(default)]
    pub unrecorded: Vec<String>,
    /// Each merge draft that waits, with its evidence.
    #[serde(default)]
    pub merges: Vec<PendingMerge>,
    /// Each open ask of the owner for a merge across agents, the oldest
    /// first. The owner closes one that no draft answers by its digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<OpenMergeAsk>,
}

/// An open ask of the owner for a merge across agents, which
/// `propose_merge` sent (ADR `skills-consolidate-before-accept`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenMergeAsk {
    /// Its number, the `outside` of the merge that answers it.
    pub id: i64,
    /// The digest of its sources. `decline_skill_merge` with it closes an
    /// ask that no draft answers.
    pub digest: String,
    /// Each source, as `agent/name`.
    pub sources: Vec<String>,
    /// The merge draft that answers it: one that waits, or one that the
    /// gate closed as `no_gain`. A decline of that draft closes the ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<i64>,
    /// Whether the gate closed that draft as `no_gain`. It is then not
    /// among the waiting drafts of the listing, and the owner may still
    /// accept it anyway or decline it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

/// Where a cluster stands with its merge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeState {
    /// Fewer than `cluster_min` kept skills: no merge is due.
    #[default]
    Short,
    /// A merge of its kept skills is due.
    Due,
    /// A merge draft of its kept skills waits.
    Waiting,
    /// The owner declined a merge of these kept skills as they are now.
    Declined,
}

/// A merge draft that waits, as the owner reviews it: one row per source
/// (ADR `skills-consolidate-before-accept`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingMerge {
    /// The draft.
    pub draft: i64,
    /// The name of the merged skill.
    pub name: String,
    /// The state of its eval run, such as `running` or `gain`.
    pub evals: String,
    /// When the merged skill applies.
    pub trigger: String,
    /// When not to use the merged skill.
    pub boundary: String,
    /// One row per absorbed skill.
    pub rows: Vec<MergeRow>,
    /// The ask of the owner, for a merge across agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside: Option<i64>,
}

/// One absorbed skill of a merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRow {
    /// The kept skill.
    pub name: String,
    /// The agent that keeps it, for a merge across agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// When it applies.
    pub trigger: String,
    /// When not to use it.
    pub boundary: String,
    /// The mean of its own kept run, the floor of its cases.
    pub kept_mean: Option<u32>,
    /// How many of the merge's eval cases are its own.
    pub cases: u32,
    /// The mean of the merged skill's trials on its cases.
    pub merged_mean: Option<u32>,
    /// The lowest of those trials.
    pub merged_low: Option<u32>,
    /// Whether a trial fell more than the margin below its kept mean.
    pub regressed: bool,
    /// The sections of the merged text that replace its sections.
    pub sections: Vec<String>,
}

/// Skills that all overlap each other at or above `cluster_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCluster {
    /// The members, in name order.
    pub members: Vec<ClusterMember>,
    /// Each pair of members, with its overlap.
    pub links: Vec<ClusterLink>,
    /// Whether the cluster has `cluster_min` members.
    pub mergeable: bool,
    /// Where its merge stands. Only kept skills merge.
    #[serde(default)]
    pub merge: MergeState,
    /// The digest of its kept skills and their records. A decline names
    /// it.
    #[serde(default)]
    pub digest: String,
}

/// One member of a cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterMember {
    /// The skill or draft name.
    pub name: String,
    /// Whether it is a kept skill, not a waiting draft.
    pub kept: bool,
}

/// Two members of a cluster and their overlap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterLink {
    /// One member.
    pub a: String,
    /// The other.
    pub b: String,
    /// The overlap, from 0 to 1000.
    pub score: u32,
}

/// The kept skills of one category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryCount {
    /// The category.
    pub category: String,
    /// How many kept skills it has.
    pub kept: u32,
}

/// One mutant run of a pushed branch (ADR `a-test-proves-its-kills`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutantRunEntry {
    /// Its number.
    pub id: i64,
    /// The project.
    pub project: String,
    /// The branch.
    pub branch: String,
    /// The commit that the run measures.
    pub head: String,
    /// `queued`, `running`, `done` or `superseded`.
    pub state: String,
    /// `gain`, `no_gain` or `unmeasured`, once done.
    pub verdict: Option<String>,
    /// Why a run is unmeasured.
    pub reason: String,
    /// The mutants that both arms measured.
    pub counted: u32,
    /// The kills that the new tests lost.
    pub lost: u32,
    /// The kills that the new tests gained.
    pub gained: u32,
    /// The counted mutants that the new tests miss.
    pub missed: u32,
    /// The mutants that the new tests miss, by name.
    pub survivors: Vec<String>,
    /// The test paths that the branch changes.
    pub tests: Vec<String>,
    /// When the push queued it, in epoch milliseconds.
    pub queued_ms: i64,
    /// When it ended, in epoch milliseconds.
    pub ended_ms: Option<i64>,
    /// The PR of the branch, once open.
    pub pr_url: Option<String>,
    /// `agent` or `owner`: who opened the PR.
    pub opened_by: Option<String>,
}

/// One patch of the assistant (ADR 0042).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchEntry {
    /// Its number.
    pub id: i64,
    /// The PR title.
    pub title: String,
    /// The PR body.
    pub body: String,
    /// `waiting`, `opened`, `merged`, `closed`, `declined` or `withdrawn`.
    pub status: String,
    /// The commit that the edits are written against.
    pub base: String,
    /// The unified diff that opening pushes.
    pub diff: String,
    /// The digest of the title, the body, the base and the diff. Opening
    /// sends it back.
    pub digest: String,
    /// The patch whose PR this one revises.
    pub revises: Option<i64>,
    /// The PR, once open.
    pub pr: Option<i64>,
    /// The URL of the PR, once open.
    pub pr_url: Option<String>,
    /// Why the owner declined it.
    pub reason: Option<String>,
    /// What the owner reads with care: an edit of a manifest, a lock
    /// file, a build script or the automation.
    pub warnings: Vec<String>,
    /// When the assistant proposed it, in epoch milliseconds.
    pub created_ms: i64,
}

/// A script that the assistant drafted, which waits for the owner
/// (ADR 0046).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptDraftEntry {
    /// Its number.
    pub id: i64,
    /// The name that `run_script` would take.
    pub name: String,
    /// The sandbox runtime, such as `python3`.
    pub runtime: String,
    /// What it does, and what its arguments and stdin are.
    pub description: String,
    /// The program.
    pub code: String,
    /// The digest of the name, the runtime, the description, the code, the
    /// usage and the purpose, and of the hash of the script that it
    /// revises. Accepting sends it back.
    pub digest: String,
    /// Whether an accepted script has the name, so accepting replaces it.
    pub revises: bool,
    /// When it was drafted, in epoch milliseconds.
    pub created_ms: i64,
    /// Its declared interface, or `None` for a draft that declares none.
    #[serde(default)]
    pub usage: Option<littleguy_core::script_usage::Usage>,
    /// The task that it serves, or empty for an older draft (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose: String,
    /// The vet of the draft as it reads now. `None` before it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vet: Option<VetEntry>,
}

/// A script that the owner accepted (ADR 0046).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptEntry {
    /// The name that `run_script` takes.
    pub name: String,
    /// The sandbox runtime, such as `python3`.
    pub runtime: String,
    /// What it does, and what its arguments and stdin are.
    pub description: String,
    /// The file in the scripts folder.
    pub path: String,
    /// The SHA-256 of the file at acceptance.
    pub sha256: String,
    /// The code in the file now. `None` when the file does not read.
    pub code: Option<String>,
    /// Whether `run_script` refuses it. It is `fault.is_some()`. It stays
    /// for an older reader. New code reads `fault`.
    pub drifted: bool,
    /// Why `run_script` refuses it, or `None` when it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<ScriptFault>,
    /// When the owner accepted it, in epoch milliseconds.
    pub accepted_ms: i64,
    /// Its declared interface, or `None` when it declares none.
    #[serde(default)]
    pub usage: Option<littleguy_core::script_usage::Usage>,
    /// The exit codes that its runs returned since its accept and that
    /// its usage does not name.
    #[serde(default)]
    pub unnamed_exits: Vec<i32>,
    /// The vet of its kept text: the vet of the draft that it came from,
    /// or for an add the newest vet of its own digest (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vet: Option<VetEntry>,
}

/// Why the file of an accepted script does not run (ADR 0046).
///
/// A missing file is not a changed file. A new `[scripts] dir` leaves each
/// file in the old folder, so the file is missing (issue 118).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScriptFault {
    /// The scripts folder `dir` has no file of the script.
    Missing {
        /// The scripts folder that the daemon uses now.
        dir: String,
    },
    /// The bytes of the file differ from the hash at acceptance.
    Changed,
    /// The file does not read, or it is not UTF-8 text.
    Unreadable {
        /// The error of the read.
        error: String,
    },
    /// The daemon has no scripts folder.
    NoFolder,
}

impl std::fmt::Display for ScriptFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { dir } => write!(
                f,
                "its file is not in {dir}. Move the file to that folder, or set the old \
                 `[scripts] dir` again"
            ),
            Self::Changed => f.write_str("its file changed since the owner accepted it"),
            Self::Unreadable { error } => write!(f, "its file does not read ({error})"),
            Self::NoFolder => f.write_str(
                "scripts need a folder. Set `dir` under [scripts], or run with a config file",
            ),
        }
    }
}

/// One run of a script: what ran and with what arguments (ADR 0046).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRunEntry {
    /// The script.
    pub name: String,
    /// The arguments, as the assistant gave them.
    pub args: Vec<String>,
    /// The stdin, as the assistant gave it.
    pub stdin: Option<String>,
    /// What happened, such as `exited 0`, or why it was refused.
    pub outcome: String,
    /// How long the code ran, in milliseconds.
    pub duration_ms: i64,
    /// When it ran, in epoch milliseconds.
    pub at_ms: i64,
    /// How many times the call started the sandbox (issue 120). A daemon
    /// from before the count sends none, which reads as 0.
    #[serde(default)]
    pub runs: u32,
}

impl ScriptRunEntry {
    /// A note when the call started the sandbox more times than its
    /// outcome shows, such as `ran 2 times`. A refusal outcome shows 0
    /// runs. Each other outcome shows 1 run.
    #[must_use]
    pub fn runs_note(&self) -> Option<String> {
        let refused = self.outcome.starts_with("refused");
        let shown = u32::from(!refused);
        if self.runs <= shown {
            return None;
        }
        let times = if self.runs == 1 { "time" } else { "times" };
        let before = if refused { " before" } else { "" };
        Some(format!("ran {} {times}{before}", self.runs))
    }
}

/// What the owner decides about a goal or an idea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDecision {
    /// Accept a proposed goal.
    Accept,
    /// Decline a proposed goal.
    Decline,
    /// Drop an active goal.
    DropGoal,
    /// Drop an open or answered idea.
    DropIdea,
    /// Reopen an idea that the assistant concluded as answered.
    ReopenIdea,
}

/// One note of a goal or an idea.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanNote {
    /// When, in epoch milliseconds.
    pub at_ms: i64,
    /// The text.
    pub text: String,
}

/// One goal that waits for the owner or is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalEntry {
    /// Its number.
    pub id: i64,
    /// `proposed` or `active`.
    pub status: String,
    /// A short name.
    pub title: String,
    /// Why it matters.
    pub why: String,
    /// How often it is checked, in minutes.
    pub check_every_minutes: Option<i64>,
    /// When the next check is due, in epoch milliseconds.
    pub next_check_ms: Option<i64>,
    /// The idea that it came from.
    pub idea: Option<i64>,
    /// The newest notes, oldest first.
    pub notes: Vec<PlanNote>,
}

/// One note of the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteEntry {
    /// Its name.
    pub name: String,
    /// The note, in markdown.
    pub text: String,
    /// When it last changed, in epoch milliseconds.
    pub updated_ms: i64,
}

/// One entry that left a memory block (ADR `memory-makes-room`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftEntry {
    /// The label of the block, such as `memory`.
    pub block: String,
    /// The whole text of the entry.
    pub entry: String,
    /// The flow labels of the entry.
    pub labels: Vec<String>,
    /// The new text of a replace. `None` for a remove.
    pub replaced_by: Option<String>,
    /// When it left, in epoch milliseconds.
    pub at_ms: i64,
}

/// One memory write that waits for the owner (ADR
/// `outside-text-is-held-apart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldItem {
    /// The id, for `memory_keep` and `memory_drop`.
    pub id: i64,
    /// The label of the block, `memory` or `user`.
    pub block: String,
    /// `add`, `replace` or `remove`.
    pub edit: String,
    /// The entry that a replace or a remove changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    /// The new text. Empty for a remove. It is outside text.
    pub text: String,
    /// The flow labels of the write.
    pub labels: Vec<String>,
    /// `tool` for a write of the `memory` tool, `pass` for a fact of the
    /// nightly pass.
    pub source: String,
    /// When it was held, in epoch milliseconds.
    pub at_ms: i64,
    /// The digest that `memory_keep` sends back.
    pub digest: String,
}

/// One entry that a newer fact ended (ADR
/// `a-fact-ends-what-it-makes-false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndItem {
    /// The id, for `memory_restore`.
    pub id: i64,
    /// The label of the block.
    pub block: String,
    /// The entry that ended.
    pub entry: String,
    /// The fact that ended it.
    pub ended_by: String,
    /// When it ended, in epoch milliseconds.
    pub at_ms: i64,
    /// Whether the owner restored it.
    pub restored: bool,
}

/// One hit of a `recall` (ADR 0061). It is the row of the `recall` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallHit {
    /// `fact`, `episode`, `note`, `idea`, `goal`, `skill`, `script`,
    /// `finding` or `page`.
    pub kind: String,
    /// The text that matched. A note, idea, goal, skill or script shows
    /// only its start.
    pub text: String,
    /// The match, from 0 to 1000.
    pub score_permille: u32,
    /// Whether it is still current: a fact not replaced, an open idea.
    pub current: bool,
    /// The memory block of a fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
    /// The name of a note, skill or script, the number of an idea or a
    /// goal, the label of a finding or the URL of a page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When it was written, as RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Whether the add time of a fact is not known. The move from
    /// `memory.db` wrote it, so it was added at or before `at`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undated: bool,
    /// The verbatim quote of a finding (ADR `a-finding-quotes-its-source`).
    /// It can differ from the quote in `text`: the support pass keeps a
    /// better one here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// How well the quote backs a finding: `full`, `partial`, `none`,
    /// `contradicted` or `unchecked`. `None` before the support pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
    /// What the quote leaves out, for a `partial` grade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    /// Whether another finding of the same sweep contradicts it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disputed: bool,
    /// How the entity graph reached the hit. `None` for a hit of the
    /// vectors (ADR `memory-is-an-entity-graph`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<RecallVia>,
}

/// How the entity graph reached a hit of a `recall`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallVia {
    /// The name of the entity that links the hit to its seed.
    pub entity: String,
    /// The fact of the vectors that named the entity.
    pub seed: String,
    /// Whether the hit is outside text.
    #[serde(default)]
    pub outside: bool,
}

/// What the filter of a recall dropped (ADR
/// `recall-drops-what-does-not-fit`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallDropped {
    /// The hits under `[memory] recall_floor`.
    pub floor: u32,
    /// The hits that the gate found did not fit the query.
    pub gate: u32,
    /// Whether the gate failed or ran late, so it dropped nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

/// One open or answered idea.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeaEntry {
    /// Its number.
    pub id: i64,
    /// A short name.
    pub title: String,
    /// What it is.
    pub body: String,
    /// When it was filed, in epoch milliseconds.
    pub created_ms: i64,
    /// The newest research notes, oldest first.
    pub notes: Vec<PlanNote>,
}

/// One file of the assistant workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    /// The path in the workspace.
    pub path: String,
    /// The size, in bytes.
    pub bytes: u64,
}

/// Who wrote one turn of the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    /// A person, on any channel.
    Person,
    /// The assistant.
    Assistant,
    /// The assistant on its own: the answer of a brief or a heartbeat.
    Unprompted,
}

/// One text turn of the conversation. Tool calls and tool results are not
/// turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// Who wrote it.
    pub from: Speaker,
    /// The text.
    pub text: String,
}

/// One past conversation in a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationEntry {
    /// The id, for [`Request::Conversation`].
    pub id: i64,
    /// When its first turn arrived, in epoch milliseconds.
    pub started_ms: i64,
    /// When its last turn arrived, in epoch milliseconds.
    pub last_ms: i64,
    /// Its turns of the web and the CLI.
    pub turns: i64,
    /// The text of its first turn.
    pub first_text: String,
    /// Whether it goes on now: no new conversation followed it.
    pub live: bool,
}

/// One turn of a past conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastTurn {
    /// Who wrote it.
    pub from: Speaker,
    /// The text. It can be empty when the turn only calls tools.
    pub text: String,
    /// The tool calls of the turn, with their results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<PastCall>,
    /// Whether the op of the turn failed. The text then says why.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

/// One tool call of a past turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastCall {
    /// The tool.
    pub tool: String,
    /// The arguments, as JSON.
    pub arguments: String,
    /// The result, when the history holds it.
    pub result: Option<String>,
}

/// One overlay version of the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayEntry {
    /// The version.
    pub version: u64,
    /// Who wrote it, such as `operator:lg-refine`.
    pub author: String,
    /// When it was stored, in RFC 3339.
    pub created_at: String,
    /// Whether the assistant runs on it.
    pub active: bool,
    /// The parts that it sets, such as `guardrails`.
    pub parts: Vec<String>,
}

/// One OAuth connection, with no credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionEntry {
    /// The integration key.
    pub integration: String,
    /// The connection id.
    pub connection: String,
    /// The provider name.
    pub provider: String,
    /// When the account was connected, in RFC 3339.
    pub created_at: String,
    /// The refresh token stopped working, so the owner must connect again.
    pub refresh_exhausted: bool,
}

/// The connected account that a call waits for (ADR
/// `a-call-waits-for-a-connect`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectNeed {
    /// The integration key. A wait can name none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration: Option<String>,
}

impl ConnectNeed {
    /// The command that connects the account.
    #[must_use]
    pub fn command(&self) -> String {
        format!(
            "lg connect {}",
            self.integration.as_deref().unwrap_or("<integration>")
        )
    }
}

/// Where a side thread stands (ADR `a-littleguy-has-side-threads`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubthreadPhase {
    /// Nothing runs. The thread takes a message.
    Idle,
    /// A turn runs.
    Working,
    /// A call waits for the owner.
    Waiting,
    /// The owner put the thread away.
    Archived,
}

impl SubthreadPhase {
    /// The words of this phase in a list.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Waiting => "waiting for you",
            Self::Archived => "archived",
        }
    }
}

/// Who opened a side thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubthreadOpener {
    /// The owner.
    Owner,
    /// The main chat of the assistant.
    Assistant,
}

/// The op of the assistant that runs now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningOp {
    /// Its run id, for [`Request::StopRun`].
    pub run: OpRunId,
    /// When it started, or went on after a decision, in epoch milliseconds.
    pub since_ms: i64,
    /// The tool call that it runs, as one short line such as `Running cargo
    /// test`. `None` while the model thinks, and from a build without
    /// `thread-steps`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// The id of the message that it answers. A heartbeat has none, and so
    /// has work that goes on after a decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<MessageId>,
    /// Whether the owner stopped it already.
    #[serde(default)]
    pub stopping: bool,
}

/// One side thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubthreadEntry {
    /// Its number.
    pub id: SubthreadId,
    /// Its name, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Where it stands.
    pub phase: SubthreadPhase,
    /// Whether the last completed turn failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_turn_failed: bool,
    /// How many messages wait for their turn.
    #[serde(default, skip_serializing_if = "none_of")]
    pub queued: u32,
    /// How many messages got no answer, and wait for the owner (ADR
    /// `a-side-thread-keeps-an-unanswered-message`).
    #[serde(default, skip_serializing_if = "none_of")]
    pub unanswered: u32,
    /// Who opened it.
    pub opener: SubthreadOpener,
    /// The project where it has a project Sprite of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The model that it picked, with each part filled. An older lg gives
    /// none, and its thread runs on the model of the main chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ThreadModel>,
    /// When it was opened, in epoch milliseconds.
    pub created_ms: i64,
    /// When it last changed, in epoch milliseconds.
    pub active_ms: i64,
    /// The tool call that it runs now (ADR
    /// `a-side-thread-says-what-it-does-now`). `None` while it rests or
    /// thinks, and from a build without `thread-steps`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<SubthreadStep>,
}

/// Whether a count is zero, and so stays off the wire.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde gives the field by reference"
)]
const fn none_of(count: &u32) -> bool {
    *count == 0
}

/// One message of a side thread that got no answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnansweredMessage {
    /// Its number.
    pub id: ThreadMessageId,
    /// The message.
    pub text: String,
    /// Why there is no answer.
    pub error: String,
    /// When it was sent, in epoch milliseconds.
    pub at_ms: i64,
}

/// The tool call that a side thread runs now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubthreadStep {
    /// Its number in the conversation. Two calls can start in one
    /// millisecond, so the start does not tell them apart.
    pub number: u64,
    /// What it does, as one short line such as `Running cargo test`.
    pub about: String,
    /// When it started, in epoch milliseconds.
    pub since_ms: i64,
}

impl SubthreadStep {
    /// What tells this step from each other one of its thread. The numbers
    /// start again when the daemon of the thread opens again, so the start
    /// is a part of it.
    #[cfg(feature = "subthreads")]
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}-{}", self.since_ms, self.number)
    }

    /// The step as the owner reads it at `now_ms`.
    #[must_use]
    pub fn line(&self, now_ms: i64) -> String {
        littleguy_core::steps::line(&self.about, self.since_ms, now_ms)
    }
}

impl SubthreadEntry {
    /// The name that a list shows.
    #[must_use]
    pub fn name(&self) -> String {
        self.title
            .clone()
            .unwrap_or_else(|| format!("Thread {}", self.id))
    }
}

/// The side thread that asks for an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskingSubthread {
    /// Its number.
    pub id: SubthreadId,
    /// The name that a list shows.
    pub name: String,
}

/// One call that waits for an approval or for a connect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalEntry {
    /// The request number.
    pub id: i64,
    /// The side thread that asks. The main chat has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subthread: Option<AskingSubthread>,
    /// The tool.
    pub tool: String,
    /// What the call does, as the approver sees it.
    pub text: String,
    /// The earlier steps of the op that the owner can undo, newest first
    /// (ADR `the-owner-undoes-a-step`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo: Vec<UndoStep>,
    /// The step whose undo the owner asked for, while it did not run yet
    /// (issue #659). The undo also takes back each later step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_asked: Option<UndoStep>,
    /// Whether an approval ends the undo of those steps and the one that
    /// the owner asked for, because nobody can take the call back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approval_ends_undo: bool,
    /// The answers about an earlier call of the tool whose outcome nobody
    /// knows. Empty when no such call holds this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub happened: Vec<Happened>,
    /// The account that the call needs, when it waits for a connect
    /// and not for an approval (ADR `a-call-waits-for-a-connect`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<ConnectNeed>,
}

/// One reflex: what it does, its switch and its numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflexView {
    /// Its name.
    pub name: String,
    /// What the assistant does that it answers.
    pub when: String,
    /// What it adds.
    pub then: String,
    /// What should happen after it in the same task.
    pub expect: String,
    /// The position of its switch.
    pub switch: littleguy_core::reflex_verdict::Switch,
    /// What the numbers say.
    pub verdict: littleguy_core::reflex_verdict::Verdict,
    /// The tasks where it spoke and where it was held back.
    pub arms: littleguy_core::reflex_verdict::Arms,
    /// The tasks that are too young to count.
    pub young: u64,
    /// The characters that it added so far.
    pub chars: u64,
}

impl ReflexView {
    /// What the reflex does now, in one line.
    #[must_use]
    pub fn state(&self) -> String {
        use littleguy_core::reflex_verdict::{MIN_ARM, Switch, Verdict};

        match (self.switch, self.verdict) {
            (Switch::Off, _) => String::from("Off."),
            (Switch::Kept, _) => {
                String::from("Always on. No task is held back, so nothing is measured.")
            }
            (Switch::On, Verdict::Measuring) => {
                format!("On. Still measuring: a verdict needs {MIN_ARM} tasks of each kind.")
            }
            (Switch::On, Verdict::Works) => String::from("On. It works."),
            (Switch::On, Verdict::Quiet) => {
                String::from("Silent. Its text changes too little, so it stopped.")
            }
        }
    }

    /// The numbers in words, one line for the tasks with the text and one
    /// for those without it.
    #[must_use]
    pub fn lines(&self) -> [String; 2] {
        let line = |what: &str, ops: u64, did: u64| {
            // A share for a person. The verdict compares whole counts.
            did.saturating_mul(100).checked_div(ops).map_or_else(
                || format!("{what}: no task yet"),
                |share| format!("{what}: {did} of {ops} tasks ({share}%)"),
            )
        };
        [
            line("With the text", self.arms.shown, self.arms.shown_did),
            line("Held back", self.arms.held, self.arms.held_did),
        ]
    }
}

/// One reflex on the past calls of the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflexTry {
    /// Its name.
    pub name: String,
    /// The tasks where it would have spoken.
    pub spoke: u64,
    /// The tasks that the try read. Each one called a tool.
    pub tasks: u64,
    /// Whether the try read every task that the database keeps.
    pub whole: bool,
    /// The newest calls that it would have answered.
    pub calls: Vec<PastMatch>,
}

impl ReflexTry {
    /// The try in words.
    #[must_use]
    pub fn words(&self) -> String {
        let Self { spoke, tasks, .. } = self;
        let mut text = match (tasks, spoke) {
            (0, _) => String::from("It read no past task that called a tool."),
            (_, 0) => format!(
                "It would have spoken in none of the {tasks} past tasks that called a tool. \
                 The case can be new."
            ),
            _ => format!(
                "It would have spoken in {spoke} of the {tasks} past tasks that called a tool."
            ),
        };
        if !self.whole {
            text.push_str(" The read ran out of time, so older tasks do not count.");
        }
        text
    }
}

/// One past call that a reflex would have answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastMatch {
    /// When it ran, in epoch milliseconds.
    pub at_ms: i64,
    /// The tool.
    pub tool: String,
    /// What it was about, such as the command, on one line.
    pub text: String,
}

impl PastMatch {
    /// The call in one line, with its day in UTC.
    #[must_use]
    pub fn line(&self) -> String {
        let day = jiff::Timestamp::from_millisecond(self.at_ms).map_or_else(
            |_| String::from("?"),
            |at| at.strftime("%Y-%m-%d").to_string(),
        );
        format!("{day}, {}: {}", self.tool, self.text)
    }
}

/// A tool that did more than its class says, so each of its calls reads as
/// one that nobody can take back (ADR `the-owner-undoes-a-step`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemotedTool {
    /// The tool.
    pub tool: String,
    /// How often it broke its class.
    pub violations: u32,
}

/// One earlier step that the owner can undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoStep {
    /// The step, as `round:position`. [`Request::Undo`] takes it.
    pub call: String,
    /// The tool.
    pub tool: String,
    /// The start of its arguments, on one line.
    pub text: String,
}

/// What the owner says about a call with an unknown outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Happened {
    /// The call took effect.
    Ran,
    /// The call did not take effect.
    NotRun,
    /// Forget each unknown outcome of the tool.
    Clear,
}

impl Happened {
    /// The word of the answer, in a button id and in a path.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Ran => "ran",
            Self::NotRun => "not-run",
            Self::Clear => "clear",
        }
    }

    /// The answer that `word` names.
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        [Self::Ran, Self::NotRun, Self::Clear]
            .into_iter()
            .find(|happened| happened.word() == word)
    }

    /// The label of its button.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ran => "It ran",
            Self::NotRun => "It did not run",
            Self::Clear => "Forget the unknown calls",
        }
    }
}

/// One allowed sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairEntry {
    /// The channel, such as `discord`.
    pub channel: String,
    /// The sender id.
    pub sender: String,
    /// `config` for a sender that the config file allows, `paired` for one
    /// that a pairing code added, `owner` for the local user.
    pub source: String,
}

/// A piece of an answer while the model writes it: a line before the
/// response line of a `chat_stream`. The pieces are a preview. The response
/// line is the answer that counts, and a piece that a slow reader misses is
/// lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Piece {
    /// A model call starts. The text of an earlier call of the turn goes.
    Restart,
    /// Text that the model wrote.
    Delta {
        /// The text.
        text: String,
    },
    /// A tool call starts or ends. An `editor_chat` gets it, and a
    /// `chat_stream` that asks with `tools`.
    Tool(ToolPiece),
    /// The op asks the editor to read or write its files. The bridge does
    /// it and sends an `editor_answer`.
    EditorCall(EditorCall),
}

/// The folder that an editor lends to an op (ADR
/// `the-assistant-in-an-editor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each one is its own capability of the editor, as the wire names it"
)]
pub struct EditorFolder {
    /// The folder of the session, as the editor names it.
    pub cwd: String,
    /// Whether the editor reads files. An older bridge lends a folder
    /// only to an editor that reads, so a missing field means it does.
    #[serde(default = "reads_by_default")]
    pub read: bool,
    /// Whether the editor writes files.
    pub write: bool,
    /// Whether the editor runs commands in its terminals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// Whether the bridge takes an [`EditorOp::Cancel`]. An older bridge
    /// does not read one, so it gets none (issue 322).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancels: bool,
}

/// The `read` of an [`EditorFolder`] that does not say.
const fn reads_by_default() -> bool {
    true
}

/// A call of an op on the files of the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorCall {
    /// The id of this editor call, for the answer.
    pub call: String,
    /// The tool call that makes it, so the editor shows it there.
    pub tool_call: String,
    /// What to do.
    pub op: EditorOp,
}

/// What an editor call does. Each path is relative to the folder of the
/// editor, and the path kernel accepted it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditorOp {
    /// Read a file, with the text that the editor has not saved.
    Read {
        /// The path.
        path: String,
        /// The first line, from 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        /// The most lines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Write files, all or none. Each one shows as a diff.
    Write {
        /// The files.
        files: Vec<FileWrite>,
    },
    /// Run a command in a terminal of the editor, in the folder of the
    /// session. The editor asks the owner first, each time.
    Run {
        /// The program.
        command: String,
        /// Its arguments.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    /// Stop the editor call with the id of this one, because the assistant
    /// no longer waits for it (issue 322). It gets no answer.
    Cancel,
}

/// One file that an editor call writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWrite {
    /// The path.
    pub path: String,
    /// The text before, or `None` for a new file.
    #[serde(default)]
    pub old: Option<String>,
    /// The text after.
    pub new: String,
}

/// What the editor did with an editor call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorAnswer {
    /// The text of a read.
    Text {
        /// The text.
        text: String,
    },
    /// The file of a read does not exist.
    Missing,
    /// The write is done.
    Done,
    /// The owner refused the write or the command in the editor.
    Refused,
    /// A command ran to its end, or to its time limit.
    Ran {
        /// The output of the terminal, maybe cut at its start.
        output: String,
        /// Whether the editor cut the output.
        #[serde(default)]
        truncated: bool,
        /// The exit code, when the command exited.
        #[serde(default)]
        exit_code: Option<i64>,
        /// The signal that ended the command, if any.
        #[serde(default)]
        signal: Option<String>,
        /// Whether the bridge killed the command at its time limit.
        #[serde(default)]
        timed_out: bool,
    },
    /// The call failed.
    Failed {
        /// Why.
        message: String,
    },
}

/// What a tool call does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPhase {
    /// The call starts.
    Start,
    /// The call returned a result.
    Done,
    /// The call returned an error.
    Failed,
}

/// A tool call of an op, as an editor or a chat page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPiece {
    /// The key of the call: its run, its round and its provider id. The
    /// start and the end of a call share it. A provider id used twice in
    /// one round gives two calls one key.
    pub call: String,
    /// The tool.
    pub tool: String,
    /// The effect of the tool, such as `read_only` or `write`.
    pub effect: String,
    /// What the call does now.
    pub phase: ToolPhase,
    /// What the call does, as one short line for a person. Only a start
    /// has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// The arguments as compact JSON, cut to
    /// [`MAX_TOOL_PIECE_CHARS`]. Only a start for an editor has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The result or the error, cut to [`MAX_TOOL_PIECE_CHARS`]. Only an
    /// end for an editor has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// The most characters of the input or the output of a [`ToolPiece`].
pub const MAX_TOOL_PIECE_CHARS: usize = 2_000;

/// What one op spent: the model calls that its drive recorded in the cost
/// ledger.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// The model calls.
    pub calls: u64,
    /// The input tokens.
    pub input_tokens: u64,
    /// The output tokens.
    pub output_tokens: u64,
    /// The cost of the priced calls, in millionths of a US dollar.
    pub cost_usd_micros: u64,
    /// The calls with no price. When it is not zero, the cost is a floor.
    pub unpriced_calls: u64,
}

/// The heartbeat setting beside the look-ahead list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AheadBeat {
    /// The time between two ticks, in minutes.
    pub every_minutes: u32,
    /// The hours with no tick, as `22:00-08:00`, in `timezone`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<String>,
    /// The IANA time zone of `quiet`.
    pub timezone: String,
    /// Whether a tick researches an open idea when no goal is due.
    pub research: bool,
}

/// What one model cost in a window, from the cost ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpend {
    /// The model id.
    pub model: String,
    /// The model calls.
    pub calls: u64,
    /// The input tokens.
    pub input_tokens: u64,
    /// The output tokens.
    pub output_tokens: u64,
    /// The cost of the priced calls, in millionths of a US dollar.
    pub cost_usd_micros: u64,
    /// The calls with no price. When it is not zero, the cost is a floor.
    pub unpriced_calls: u64,
}

/// What one side thread spent in a window (ADR
/// `a-side-thread-shows-its-cost`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSpend {
    /// The number of the thread.
    pub thread: SubthreadId,
    /// Its name, as a list shows it.
    pub name: String,
    /// One row for each model that it called, the most expensive first.
    pub models: Vec<ModelSpend>,
}

/// The profile sections that an op in a wait does not see yet. The op
/// finishes on the profile of its start, and the next message uses the new
/// one (issue #487).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldSections {
    /// The request that the op waits on.
    pub approval: i64,
    /// The sections that changed since the op read its profile.
    pub sections: Vec<String>,
}

/// The answer of the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    /// The assistant answered.
    Reply {
        /// The answer text.
        text: String,
        /// What the op spent, from the cost ledger. A daemon that does not
        /// report it, and a reply after an approval, leave it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    /// The message id was delivered before. Nothing ran again.
    Duplicate {
        /// The answer to that message, if the conversation still tells it.
        last_answer: Option<String>,
    },
    /// The op ran, but it ended without an answer.
    NoAnswer {
        /// Why, from the agent state.
        reason: String,
    },
    /// The sender is not paired with this daemon.
    Pairing {
        /// The code to give the owner. `None` when too many codes are live.
        code: Option<String>,
    },
    /// The daemon dropped the message.
    Dropped,
    /// A pairing code was redeemed.
    Paired {
        /// The sender that may talk to the assistant now.
        sender: String,
    },
    /// The side threads, the newest change first.
    Subthreads {
        /// One entry a thread.
        entries: Vec<SubthreadEntry>,
    },
    /// One side thread, at a read or after it opened or changed.
    Subthread {
        /// The thread.
        entry: SubthreadEntry,
    },
    /// The messages of a side thread that got no answer, the first one
    /// first.
    SubthreadUnanswered {
        /// One entry a message.
        entries: Vec<UnansweredMessage>,
    },
    /// The threads that got their messages again.
    SubthreadsResent {
        /// How many messages went out.
        messages: u64,
        /// Each thread that got one.
        threads: Vec<SubthreadEntry>,
    },
    /// The allowed senders.
    Pairs {
        /// Each allowed sender, by channel.
        entries: Vec<PairEntry>,
    },
    /// The answer to an unpair request.
    Unpaired {
        /// Whether a paired sender was removed.
        removed: bool,
    },
    /// The link to open in a browser on this machine.
    ConnectLink {
        /// The link. It holds a one-time session token.
        link: String,
    },
    /// The OAuth connections.
    Connections {
        /// Each connection.
        entries: Vec<ConnectionEntry>,
    },
    /// The answer to a disconnect request.
    Disconnected {
        /// Whether the connection existed.
        removed: bool,
    },
    /// The op waits until a person approves a call or connects an account.
    Waiting {
        /// The request number.
        approval: i64,
        /// The account that the call needs, when it waits for a connect
        /// and not for an approval (ADR `a-call-waits-for-a-connect`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connect: Option<ConnectNeed>,
    },
    /// A call waits for a person, so the daemon took no new message.
    Busy {
        /// The request number of the call that waits.
        approval: i64,
        /// The account that the call needs, when it waits for a connect
        /// and not for an approval (ADR `a-call-waits-for-a-connect`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connect: Option<ConnectNeed>,
    },
    /// The calls that wait for an approval.
    Approvals {
        /// Each call, oldest first.
        entries: Vec<ApprovalEntry>,
    },
    /// An undo, an answer about an unknown outcome or a clear went to the
    /// assistant. The text says what happens next.
    Noted {
        /// The text, for a person.
        text: String,
    },
    /// The conversation starts over.
    Cleared,
    /// A decision went to the assistant. Its answer went to the requester.
    Decided {
        /// The request number.
        approval: i64,
    },
    /// The proposer wrote an overlay. It waits for `lg refine activate`.
    Proposed {
        /// The stored version.
        version: u64,
        /// The overlay JSON.
        overlay: String,
    },
    /// The proposer kept the active overlay.
    Kept,
    /// The overlay versions.
    Overlays {
        /// The active version, if any.
        active: Option<u64>,
        /// The `seq` of the last move of the pointer, or `None` before the
        /// first move. An `overlay_activate` passes it back in `expected`.
        #[serde(default)]
        head: Option<u64>,
        /// Each version, oldest first.
        entries: Vec<OverlayEntry>,
    },
    /// One overlay version.
    Overlay {
        /// The version.
        entry: OverlayEntry,
        /// The overlay JSON.
        overlay: String,
    },
    /// An overlay was stored. It is not active.
    OverlayStored {
        /// The version.
        version: u64,
    },
    /// The prompt cases and runs (ADR `a-prompt-edit-proves-itself`).
    PromptCases {
        /// The cases: the owner's, then the read-only cases of skills.
        cases: Vec<PromptCaseEntry>,
        /// The newest runs, newest first.
        runs: Vec<PromptRunEntry>,
        /// The size of the next run.
        estimate: Box<PromptEstimate>,
    },
    /// A case drafted from a wrong reply. Nothing is saved.
    PromptCaseDraft {
        /// The task.
        task: String,
        /// The checks.
        checks: Vec<littleguy_core::skill_gate::Check>,
    },
    /// The words that cover the items of the coach. An item that no words
    /// cover is not in the list.
    CoachQuotes {
        /// The quotes, in the order of the items.
        quotes: Vec<CoachQuote>,
    },
    /// The edit that fits an answer into the text, when one passed.
    CoachTidy {
        /// The edit, or `None` when no edit stayed inside the limits.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<CoachEdit>,
        /// Why there is no edit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// The corrections that the owner gave at least three times.
    CoachRepeats {
        /// The messages of the owner that the model read.
        read: usize,
        /// The corrections, at most three.
        repeats: Vec<littleguy_core::coach::repeats::Repeat>,
    },
    /// A prompt run waits. For a retry with a key, it names the first run.
    /// That run can be finished.
    PromptRunQueued {
        /// The run.
        id: i64,
    },
    /// One prompt run.
    PromptRun {
        /// The run.
        run: Box<PromptRunEntry>,
        /// Its report, as JSON: the cases, the causes, the edits and the
        /// held-out judgements.
        report: String,
        /// Its trials, in the order they ran.
        trials: Vec<PromptTrialEntry>,
    },
    /// The assistant runs on `version` from its next op. Both
    /// `overlay_activate` and `overlay_rollback` get it.
    OverlayActive {
        /// The active version.
        version: u64,
        /// The version that was active before, if any.
        previous: Option<u64>,
        /// The daemon checked the `expected` pointer of the request. A
        /// caller that sent `expected` and gets no `guarded` talks to an
        /// older daemon, which moved the pointer unchecked.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        guarded: bool,
        /// The `seq` of the move that this answer reports. When the version
        /// was already active and nothing moved, it is the head as it
        /// stands. A caller stores it and compares it with `head` of the
        /// next `overlays`: a different head means that someone moved the
        /// pointer after this answer, also away and back to the same
        /// version. A second read of `overlays` races such a move, so the
        /// answer carries the head of its own move.
        ///
        /// It is absent before the first move, from an older daemon, and
        /// when the daemon cannot tell that the head belongs to this move.
        /// A failed read of the head after a move also leaves it out: the
        /// move stands, so the answer is never an error. The daemon never
        /// names the head of a later move.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<u64>,
    },
    /// The pointer moved after the caller read it, so it did not move
    /// now. Only an `overlay_activate` with `expected` gets it.
    OverlayMoved {
        /// The version that the request named.
        version: u64,
        /// The active version now, if any, as `overlays` names it.
        active: Option<u64>,
        /// The `seq` of the last move now, if any, as `overlays` names it.
        head: Option<u64>,
    },
    /// The daemon read its config file again.
    Reloaded {
        /// The sections that changed and apply now.
        applied: Vec<String>,
        /// The sections that changed and apply at the next start.
        restart: Vec<String>,
        /// What to write for each retired key that the file still sets.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<String>,
        /// The sections that an op does not see yet, because it waits for
        /// a decision. `None` when no request waits or no such section
        /// changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held: Option<HeldSections>,
    },
    /// The past conversations, newest first.
    Conversations {
        /// The conversations.
        entries: Vec<ConversationEntry>,
        /// How many days an ended run stays: `[runs] keep_days`.
        keep_days: u32,
        /// Whether the oldest one began before the runs that stay, so its
        /// first turns are gone.
        partial: bool,
        /// The owner whose conversations these are. The default owner is
        /// `$USER`, so a start under another user reads another history
        /// (issue #424). `None` from a daemon that is older than the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
    },
    /// One past conversation, oldest first.
    Conversation {
        /// Its id.
        id: i64,
        /// Its turns.
        turns: Vec<PastTurn>,
    },
    /// The turns that hold a phrase, newest first.
    FoundPast {
        /// The phrase, as the find read it.
        phrase: String,
        /// Each turn that holds it, at most `littleguy_core::find::MAX_HITS`.
        hits: Vec<littleguy_core::find::Hit>,
        /// Whether older turns hold it too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
    },
    /// When the owner wrote, on a grid of local weekdays by hours.
    Rhythm {
        /// The time of the read, in epoch milliseconds.
        now_ms: i64,
        /// The IANA zone of the weekdays and the hours.
        zone: String,
        /// The days of the window.
        days: u32,
        /// Whether turns of the window may be gone: it starts before the
        /// kept days of `[runs] keep_days`, and no older op is left.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        partial: bool,
        /// The turns on the grid.
        rhythm: littleguy_core::rhythm::Rhythm,
        /// The heartbeat, when `lg.toml` has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heartbeat: Option<littleguy_core::rhythm::Heartbeat>,
    },
    /// Which kept skills the ops of a window loaded.
    Shelf {
        /// The time of the read, in epoch milliseconds.
        now_ms: i64,
        /// The days of the window.
        days: u32,
        /// Whether the gate log lost loads of the window to its trim.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        partial: bool,
        /// Whether the skill catalog keeps the skills that are not core
        /// out of the system prompt.
        catalog: bool,
        /// The skills and their standing.
        shelf: littleguy_core::shelf::Shelf,
    },
    /// The reversibility mode and counters of the assistant.
    Reversibility {
        /// The mode of the config: `off`, `shadow` or `enforce`.
        mode: String,
        /// The counters of this life of the assistant. `None` until the
        /// first op in shadow ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counters: Option<Box<autumn_harvest_agent::reversibility::RevCounters>>,
        /// The tools whose class the engine does not trust now.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        demoted: Vec<DemotedTool>,
    },
    /// The reflexes of the build, with their switches and their numbers.
    Reflexes {
        /// The reflexes, by name.
        reflexes: Vec<ReflexView>,
    },
    /// What some reflexes would have done on the past calls.
    ReflexTries {
        /// One try for each reflex.
        tries: Vec<ReflexTry>,
    },
    /// The pages that `web_fetch` read in a window, host by host.
    Sources {
        /// The time of the read, in epoch milliseconds.
        now_ms: i64,
        /// The days of the window.
        days: u32,
        /// Whether the fetch log lost pages of the window to its trim.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        partial: bool,
        /// The hosts and the verdict.
        sources: littleguy_core::sources::Sources,
    },
    /// How long the brief waited for the owner on each morning.
    BriefWait {
        /// The time of the read, in epoch milliseconds.
        now_ms: i64,
        /// The days of the window.
        days: u32,
        /// Whether a purge took turns of the window, or the tick log
        /// trimmed briefs of it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        partial: bool,
        /// The brief, when `lg.toml` has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        brief: Option<littleguy_core::brief_wait::Brief>,
        /// The mornings of the window.
        wait: littleguy_core::brief_wait::BriefWait,
    },
    /// The text turns of the conversation, oldest first.
    History {
        /// The turns.
        turns: Vec<Turn>,
    },
    /// The turns that the assistant sent on its own after the seen mark.
    Unread {
        /// How many.
        count: u64,
    },
    /// What waits on each tab of the workspace page. Each count is the
    /// count of the listing of its tab, with no regard to the council.
    TabCounts {
        /// The proposed goals.
        goals: u32,
        /// The skill drafts whose evals do not run.
        skills: u32,
        /// The patches that wait, or `None` when patches are off.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patches: Option<u32>,
        /// The script drafts, or `None` when scripts are off.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scripts: Option<u32>,
    },
    /// The seen mark is kept.
    Seen,
    /// The chat thread.
    Thread {
        /// The text turns, oldest first.
        turns: Vec<Turn>,
        /// The kept news that left the window, oldest first.
        earlier: Vec<KeptNews>,
        /// The id of the newest kept news row, or 0 with none.
        kept: u64,
    },
    /// The editor call took the answer.
    Answered,
    /// The answer to an [`Request::EditorThread`].
    EditorThread {
        /// Whether the conversation that goes on holds a message of the
        /// thread.
        joined: bool,
    },
    /// The answer to an [`Request::EditorReplay`].
    EditorReplay {
        /// The last turns, oldest first.
        turns: Vec<Turn>,
        /// How many turns come before them.
        older: usize,
    },
    /// The answer to [`Request::Running`].
    Running {
        /// The op that runs, or `None` while the assistant rests or waits
        /// for a decision.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op: Option<RunningOp>,
    },
    /// The answer to an [`Request::EditorStop`] and a [`Request::StopRun`].
    Stopped {
        /// Whether the op of the message ran and now stops.
        stopped: bool,
    },
    /// The files of the assistant workspace, by path.
    Workspace {
        /// The files.
        files: Vec<WorkspaceEntry>,
    },
    /// One file of the assistant workspace.
    WorkspaceFile {
        /// The path in the workspace.
        path: String,
        /// The size, in bytes.
        bytes: u64,
        /// The text. `None` when the file is not UTF-8 text, or is too
        /// large to show.
        text: Option<String>,
    },
    /// The notes of the assistant, by name.
    Notes {
        /// Each note.
        notes: Vec<NoteEntry>,
    },
    /// The entries that left a memory block, newest first.
    MemoryLeft {
        /// Each entry.
        entries: Vec<LeftEntry>,
    },
    /// The memory writes that wait for the owner, oldest first.
    MemoryHeld {
        /// Each entry. Its text is outside text.
        entries: Vec<HeldItem>,
    },
    /// The entries that a newer fact ended, newest first.
    MemoryEnded {
        /// Each end.
        ends: Vec<EndItem>,
    },
    /// The SQL profile of this process (ADR sql-profiling).
    SqlProfile {
        /// The totals, the slow list and the plans.
        profile: Box<littleguy_stores::sql_profile::Snapshot>,
    },
    /// What the assistant spent on models in a window, the most
    /// expensive model first.
    Spend {
        /// The start of the window, in milliseconds since the Unix epoch.
        since_ms: i64,
        /// One row for each model that the window called.
        models: Vec<ModelSpend>,
        /// Whether the window starts before the calls that the ledger
        /// keeps, so older calls may be gone.
        #[serde(default)]
        partial: bool,
        /// What each side thread spent, the most expensive first. The rows
        /// of `models` hold it already. An older lg, and a build without
        /// `thread-spend`, give none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        threads: Vec<ThreadSpend>,
    },
    /// What wakes the assistant in a window, the soonest first.
    Ahead {
        /// The time of the list, in epoch milliseconds.
        now_ms: i64,
        /// The window in hours.
        hours: u32,
        /// When the engine timer fires next, in epoch milliseconds. It
        /// aims at the earliest planned wake, so it can come before the
        /// first entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timer_ms: Option<i64>,
        /// The heartbeat setting, when the heartbeat is on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heartbeat: Option<AheadBeat>,
        /// Each wake in the window.
        entries: Vec<littleguy_core::ahead::Entry>,
        /// The booked wakes of the window that the assistant cancelled, and
        /// with goals and ideas off, the pending ones. They wake nothing. A calendar that holds one drops it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cancelled: Vec<littleguy_core::ahead::Entry>,
        /// The id of the calendar of this daemon. It keeps the events of
        /// two daemons apart. `None` for a daemon with no store.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        calendar: Option<String>,
    },
    /// What the assistant did on its own in a window, from the tick log.
    Lately {
        /// The time of the list, in epoch milliseconds.
        now_ms: i64,
        /// The window in hours.
        hours: u32,
        /// Whether the tick log lost older ticks of the window. It keeps
        /// its newest rows only.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        partial: bool,
        /// One tally for each kind of tick that ran in the window.
        tallies: Vec<littleguy_core::lately::Tally>,
        /// The newest ticks of the window, newest first.
        ticks: Vec<littleguy_core::lately::Tick>,
    },
    /// What each local day cost and what ran on its own that day, newest
    /// first.
    Diary {
        /// The time of the diary, in epoch milliseconds.
        now_ms: i64,
        /// The IANA zone of the days.
        zone: String,
        /// Whether the tick log lost older ticks of the diary. It keeps its
        /// newest rows only.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        partial: bool,
        /// Each day, today first.
        days: Vec<littleguy_core::diary::Day>,
    },
    /// What a merge or an unmerge of entities did.
    MemoryMerged {
        /// What changed, for the owner.
        text: String,
    },
    /// What a `recall` found, best first.
    Recalled {
        /// Each hit.
        hits: Vec<RecallHit>,
        /// What the floor and the gate dropped (ADR
        /// `recall-drops-what-does-not-fit`). `None` with no filter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dropped: Option<RecallDropped>,
    },
    /// The health of the memory store.
    MemoryHealth {
        /// The counts, sizes and timings.
        health: Box<littleguy_stores::memory_health::Health>,
    },
    /// The newest nodes of one label.
    MemoryNodes {
        /// The label.
        label: String,
        /// The nodes, newest first.
        nodes: Vec<littleguy_stores::memory_health::MemoryNode>,
    },
    /// One node of the memory graph.
    MemoryNode {
        /// The node, or `None` when no current node has the id.
        node: Option<Box<littleguy_stores::memory_health::NodeDetail>>,
    },
    /// The disk of the assistant.
    Disk {
        /// The space, the build folders and the last sweep.
        disk: Box<crate::disk::DiskHealth>,
    },
    /// The goals and the ideas of the assistant.
    Plans {
        /// The active goals, then the proposed ones.
        goals: Vec<GoalEntry>,
        /// The open ideas, oldest first.
        ideas: Vec<IdeaEntry>,
        /// The newest answered ideas, the last concluded first. An older
        /// daemon sends none.
        #[serde(default)]
        answered: Vec<IdeaEntry>,
    },
    /// The skills of the skills folder, the files that do not load, and
    /// the drafts that wait.
    Skills {
        /// The skills that load, by name.
        skills: Vec<SkillEntry>,
        /// The files that do not load.
        invalid: Vec<InvalidSkill>,
        /// The drafts of the assistant, oldest first.
        drafts: Vec<SkillDraftEntry>,
        /// How the gate stands, when this build has it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gate: Option<Box<EvalGate>>,
        /// The newest eval runs, newest first: the log of the gate.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        eval_runs: Vec<EvalRunEntry>,
        /// The skills that keep evals for a re-run.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        kept_evals: Vec<String>,
        /// The clusters and the categories over their cap. An older daemon
        /// sends none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consolidation: Option<Box<SkillConsolidation>>,
        /// Each risky path through the kept skills and scripts: a secret
        /// read or a download that reaches a send out or a run (ADR
        /// `a-skill-is-vetted-for-its-use`). It never blocks a kept item.
        /// An older daemon sends none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chains: Vec<ChainEntry>,
        /// The metaskill of the agent. An older daemon sends none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metaskill: Option<Box<MetaskillEntry>>,
        /// Why the last sync of the skills folder did not reach the
        /// assistant, or `None` when it did. The assistant then runs on an
        /// older skill set, so the owner must see it, not only the log
        /// (autumn-harvest issue #3163). It also says when no `[refine]`
        /// section is there, so no kept skill loads and only the metaskill
        /// works (issue #383). An older daemon sends none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync_failure: Option<String>,
    },
    /// The eval runs of one lesson draft of zerg, newest first, with
    /// their cases and trials (ADR `lessons-prove-their-gain`). Each has
    /// the subject `lesson` and the name `lesson:<key>`.
    LessonEvals {
        /// The runs, superseded ones too.
        runs: Vec<EvalRunEntry>,
    },
    /// The test cases from past messages of the owner, by skill.
    SessionCases {
        /// The cases, newest first for each skill.
        cases: Vec<SessionCaseEntry>,
    },
    /// The runs that improve a kept skill.
    SkillImprovements {
        /// The kept skills, by name.
        skills: Vec<SkillImproveEntry>,
        /// The newest runs, newest first.
        runs: Vec<PromptRunEntry>,
    },
    /// The metaskill of the agent.
    Metaskill {
        /// The text, and whether it is the one that lg ships.
        metaskill: Box<MetaskillEntry>,
    },
    /// The verdicts of a dry-run vet of the kept library.
    KeptVets {
        /// Each kept item that the dry run vetted.
        vets: Vec<KeptVetEntry>,
        /// The kept scripts whose file did not read, so the dry run could
        /// not vet them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unread: Vec<String>,
    },
    /// The consolidation of the skills alone.
    SkillConsolidation {
        /// The clusters and the categories over their cap.
        consolidation: Box<SkillConsolidation>,
    },
    /// The patches of the assistant: the waiting ones and the open PRs
    /// first, then the newest that ended.
    Patches {
        /// The repository, `owner/name`.
        repo: String,
        /// Each patch.
        patches: Vec<PatchEntry>,
    },
    /// The mutant runs, newest first: the no-gain log.
    MutantRuns {
        /// Each run.
        runs: Vec<MutantRunEntry>,
        /// How many runs ended `no_gain`.
        fired: u32,
    },
    /// The owner opened the branch of a mutant run as a PR.
    MutantBranchOpened {
        /// The run.
        id: i64,
        /// The URL of the PR.
        url: String,
    },
    /// The owner opened a patch as a draft PR.
    PatchOpened {
        /// The patch.
        id: i64,
        /// The PR number.
        pr: i64,
        /// The URL of the PR.
        url: String,
    },
    /// The saved scripts of the assistant.
    Scripts {
        /// The scripts folder.
        dir: String,
        /// Whether a script may use the network.
        network: bool,
        /// The drafts that wait, oldest first.
        drafts: Vec<ScriptDraftEntry>,
        /// The accepted scripts, by name.
        scripts: Vec<ScriptEntry>,
        /// The newest runs, the newest first.
        runs: Vec<ScriptRunEntry>,
    },
    /// What a listing asked for is not set up in this daemon: a section is
    /// missing, or this build lacks the feature. It is not a failure. The
    /// message says how to turn it on.
    Off {
        /// What is off, and how to turn it on.
        message: String,
    },
    /// The request was not valid, or the daemon failed.
    Error {
        /// What went wrong.
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 129: `undated` is left out when false, and an older daemon
    /// that sends no `undated` reads as dated.
    #[test]
    fn a_recall_hit_keeps_the_wire_of_older_versions() {
        let hit = RecallHit {
            kind: String::from("fact"),
            text: String::from("tea"),
            score_permille: 500,
            current: true,
            block: None,
            name: None,
            at: Some(String::from("2026-03-01T00:00:00Z")),
            undated: false,
            quote: None,
            support: None,
            missing: None,
            disputed: false,
            via: None,
        };
        let dated = serde_json::to_value(&hit).unwrap();
        assert!(dated.get("undated").is_none(), "{dated}");
        for absent in ["via", "quote", "support", "missing", "disputed"] {
            assert!(dated.get(absent).is_none(), "{absent}: {dated}");
        }
        let older: RecallHit = serde_json::from_value(dated).unwrap();
        assert_eq!(older, hit);
        let moved = RecallHit {
            undated: true,
            ..hit
        };
        let wire = serde_json::to_value(&moved).unwrap();
        assert_eq!(wire["undated"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<RecallHit>(wire).unwrap(), moved);
    }

    #[test]
    fn a_response_carries_its_kind() {
        let json = serde_json::to_value(Response::Reply {
            text: String::from("hi"),
            usage: None,
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({"kind": "reply", "text": "hi"}));
        let back: Response = serde_json::from_value(json).unwrap();
        assert_eq!(
            back,
            Response::Reply {
                text: String::from("hi"),
                usage: None,
            }
        );
    }

    #[test]
    fn an_activation_names_the_pointer_it_read_on_the_wire() {
        let request = |expected| Request::OverlayActivate {
            version: 3,
            expected,
        };
        // An older caller sends no `expected`, and its line still reads.
        assert_eq!(
            serde_json::to_value(request(None)).unwrap(),
            serde_json::json!({"kind": "overlay_activate", "version": 3})
        );
        let old: Request =
            serde_json::from_str(r#"{"kind":"overlay_activate","version":3}"#).unwrap();
        assert_eq!(old, request(None));
        for (active, head) in [(Some(2), Some(7)), (None, None)] {
            let expected = ExpectedPointer { active, head };
            let json = serde_json::json!({
                "kind": "overlay_activate",
                "version": 3,
                "expected": {"active": active, "head": head},
            });
            assert_eq!(serde_json::to_value(request(Some(expected))).unwrap(), json);
            let back: Request = serde_json::from_value(json).unwrap();
            assert_eq!(back, request(Some(expected)));
        }
    }

    #[test]
    fn a_partial_or_null_expected_pointer_is_refused() {
        for line in [
            // `null` never falls back to an unchecked activation.
            r#"{"kind":"overlay_activate","version":3,"expected":null}"#,
            // A copy of `active` alone misses a move away and back.
            r#"{"kind":"overlay_activate","version":3,"expected":{"active":2}}"#,
            r#"{"kind":"overlay_activate","version":3,"expected":{"head":7}}"#,
            r#"{"kind":"overlay_activate","version":3,"expected":2}"#,
            r#"{"kind":"overlay_activate","version":3,"expected":{"active":2,"head":7,"x":1}}"#,
        ] {
            assert!(serde_json::from_str::<Request>(line).is_err(), "{line}");
        }
    }

    #[test]
    fn the_answers_carry_the_pointer_and_the_guard() {
        // `head` is always on the wire, so `null` reads as no move yet.
        assert_eq!(
            serde_json::to_value(Response::Overlays {
                active: None,
                head: None,
                entries: Vec::new(),
            })
            .unwrap(),
            serde_json::json!({"kind": "overlays", "active": null, "head": null, "entries": []})
        );
        let older: Response =
            serde_json::from_str(r#"{"kind":"overlays","active":1,"entries":[]}"#).unwrap();
        assert_eq!(
            older,
            Response::Overlays {
                active: Some(1),
                head: None,
                entries: Vec::new(),
            }
        );
        let active = |guarded| Response::OverlayActive {
            version: 2,
            previous: Some(1),
            guarded,
            head: None,
        };
        let guarded = serde_json::json!({"kind": "overlay_active", "version": 2, "previous": 1, "guarded": true});
        assert_eq!(serde_json::to_value(active(true)).unwrap(), guarded);
        assert_eq!(
            serde_json::from_value::<Response>(guarded).unwrap(),
            active(true)
        );
        // An older daemon writes no `guarded`, and it reads as unchecked.
        let unguarded = serde_json::json!({"kind": "overlay_active", "version": 2, "previous": 1});
        assert_eq!(serde_json::to_value(active(false)).unwrap(), unguarded);
        assert_eq!(
            serde_json::from_value::<Response>(unguarded).unwrap(),
            active(false)
        );
        for (active, head) in [(Some(1), Some(6)), (None, None)] {
            let moved = Response::OverlayMoved {
                version: 3,
                active,
                head,
            };
            let json = serde_json::json!({"kind": "overlay_moved", "version": 3, "active": active, "head": head});
            assert_eq!(serde_json::to_value(&moved).unwrap(), json);
            assert_eq!(serde_json::from_value::<Response>(json).unwrap(), moved);
        }
    }

    #[test]
    fn an_activation_answer_names_the_head_of_its_move() {
        let with_head = Response::OverlayActive {
            version: 2,
            previous: Some(1),
            guarded: true,
            head: Some(7),
        };
        let json = serde_json::json!({
            "kind": "overlay_active", "version": 2, "previous": 1, "guarded": true, "head": 7,
        });
        assert_eq!(serde_json::to_value(&with_head).unwrap(), json);
        let back: Response = serde_json::from_value(json).unwrap();
        assert!(
            matches!(back, Response::OverlayActive { head: Some(7), .. }),
            "the head reads back as 7"
        );
        // No head stays off the wire, so an older reader sees the old line.
        let no_head = serde_json::to_value(Response::OverlayActive {
            version: 2,
            previous: Some(1),
            guarded: false,
            head: None,
        })
        .unwrap();
        assert_eq!(
            no_head,
            serde_json::json!({"kind": "overlay_active", "version": 2, "previous": 1})
        );
        // A reply from an older daemon has no head, and it reads as none.
        let older: Response = serde_json::from_str(
            r#"{"kind":"overlay_active","version":2,"previous":1,"guarded":true}"#,
        )
        .unwrap();
        assert!(
            matches!(
                older,
                Response::OverlayActive {
                    head: None,
                    guarded: true,
                    ..
                }
            ),
            "an older line reads with no head"
        );
    }

    #[test]
    fn a_piece_carries_its_kind() {
        assert_eq!(
            serde_json::to_value(Piece::Delta {
                text: String::from("I try")
            })
            .unwrap(),
            serde_json::json!({"kind": "delta", "text": "I try"})
        );
        assert_eq!(
            serde_json::to_value(Piece::Restart).unwrap(),
            serde_json::json!({"kind": "restart"})
        );
        let request: Request = serde_json::from_value(serde_json::json!({
            "kind": "chat_stream", "message_id": "m-1", "text": "hello",
        }))
        .unwrap();
        // An older client asks for no tool line, so it gets none.
        assert!(matches!(request, Request::ChatStream { tools: false, .. }));
    }

    /// ADR `a-colleague-is-not-the-owner`: a colleague names itself on the
    /// wire. An old daemon refuses the kind, so a caller never reaches it
    /// as the owner by mistake.
    #[test]
    fn a_colleague_names_itself() {
        let request = Request::ChatFrom {
            message_id: String::from("m-1"),
            from: String::from("guest:vesper"),
            text: String::from("hello"),
        };
        let wire = serde_json::json!({
            "kind": "chat_from", "message_id": "m-1", "from": "guest:vesper", "text": "hello",
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Request>(wire).unwrap(), request);
        let missing = serde_json::json!({"kind": "chat_from", "message_id": "m-1", "text": "hi"});
        assert!(serde_json::from_value::<Request>(missing).is_err());
    }

    /// ADR 0067: an add that does not replace leaves `replace` off the
    /// wire, and a caller that omits it adds.
    #[test]
    fn an_added_skill_replaces_only_when_asked() {
        let add = Request::AddSkill {
            name: String::from("deploy"),
            description: String::from("Ship the site."),
            body: String::from("1. Build."),
            replace: false,
        };
        let json = serde_json::json!({
            "kind": "add_skill", "name": "deploy",
            "description": "Ship the site.", "body": "1. Build.",
        });
        assert_eq!(serde_json::to_value(&add).unwrap(), json);
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), add);
        let replace = Request::AddSkill {
            name: String::from("deploy"),
            description: String::from("Ship the site."),
            body: String::from("1. Build."),
            replace: true,
        };
        let json = serde_json::to_value(&replace).unwrap();
        assert_eq!(json["replace"], true);
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), replace);
    }

    #[test]
    fn a_reply_carries_its_usage_on_the_wire() {
        let usage = Usage {
            calls: 2,
            input_tokens: 1830,
            output_tokens: 212,
            cost_usd_micros: 4100,
            unpriced_calls: 0,
        };
        let json = serde_json::to_value(Response::Reply {
            text: String::from("hi"),
            usage: Some(usage),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "reply", "text": "hi", "usage": {
                "calls": 2, "input_tokens": 1830, "output_tokens": 212,
                "cost_usd_micros": 4100, "unpriced_calls": 0,
            }})
        );
        let back: Response = serde_json::from_value(json).unwrap();
        assert!(matches!(back, Response::Reply { usage: Some(read), .. } if read == usage));
    }

    /// Issue 118: the fault of a script goes on the wire, and a reply of
    /// an older daemon without it still reads.
    #[test]
    fn a_script_carries_its_fault_and_an_older_reply_still_reads() {
        let older = r#"{"name":"hello","runtime":"sh","description":"Says hi.","path":"/s/hello.sh","sha256":"ab","code":null,"drifted":true,"accepted_ms":0}"#;
        let entry: ScriptEntry = serde_json::from_str(older).unwrap();
        assert_eq!(entry.fault, None);
        assert!(entry.drifted);
        let missing = ScriptEntry {
            fault: Some(ScriptFault::Missing {
                dir: String::from("/new"),
            }),
            ..entry.clone()
        };
        let line = serde_json::to_string(&missing).unwrap();
        assert!(
            line.contains(r#""fault":{"kind":"missing","dir":"/new"}"#),
            "{line}"
        );
        assert_eq!(serde_json::from_str::<ScriptEntry>(&line).unwrap(), missing);
        let pinned = ScriptEntry {
            drifted: false,
            ..entry
        };
        let line = serde_json::to_string(&pinned).unwrap();
        assert!(!line.contains("fault"), "{line}");
        // The CLI line, the tab and the refusal show these texts.
        for (fault, text) in [
            (
                ScriptFault::Missing {
                    dir: String::from("/new"),
                },
                "its file is not in /new. Move the file to that folder, or set the old \
                 `[scripts] dir` again",
            ),
            (
                ScriptFault::Changed,
                "its file changed since the owner accepted it",
            ),
            (
                ScriptFault::NoFolder,
                "scripts need a folder. Set `dir` under [scripts], or run with a config file",
            ),
            (
                ScriptFault::Unreadable {
                    error: String::from("denied"),
                },
                "its file does not read (denied)",
            ),
        ] {
            assert_eq!(fault.to_string(), text);
            let line = serde_json::to_string(&fault).unwrap();
            assert_eq!(serde_json::from_str::<ScriptFault>(&line).unwrap(), fault);
        }
    }

    #[test]
    fn the_skill_eval_requests_have_their_shape() {
        for (request, shape) in [
            (
                Request::AcceptSkill {
                    draft: 2,
                    anyway: false,
                    clear_flags: Vec::new(),
                },
                serde_json::json!({"kind": "accept_skill", "draft": 2}),
            ),
            (
                Request::AcceptSkill {
                    draft: 2,
                    anyway: true,
                    clear_flags: Vec::new(),
                },
                serde_json::json!({"kind": "accept_skill", "draft": 2, "anyway": true}),
            ),
            (
                Request::RerunSkillEvals {
                    skill: None,
                    reason: String::from("routing changed"),
                },
                serde_json::json!({"kind": "rerun_skill_evals", "reason": "routing changed"}),
            ),
            (
                Request::RerunSkillEvals {
                    skill: Some(String::from("deploy")),
                    reason: String::from("owner"),
                },
                serde_json::json!({"kind": "rerun_skill_evals", "skill": "deploy", "reason": "owner"}),
            ),
            (
                Request::RerunDraftEvals {
                    draft: 4,
                    reason: String::from("owner"),
                },
                serde_json::json!({"kind": "rerun_draft_evals", "draft": 4, "reason": "owner"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&request).unwrap(), shape);
            assert_eq!(serde_json::from_value::<Request>(shape).unwrap(), request);
        }
    }

    /// ADR `lessons-prove-their-gain`: zerg mirrors these shapes.
    #[test]
    fn the_lesson_eval_requests_and_answer_have_their_shape() {
        let run = Request::RunLessonEvals {
            lesson: String::from("register-libraries-first"),
            null_hypothesis: String::from("I placed parts first."),
            evals: vec![littleguy_core::skill_gate::EvalCase {
                task: String::from("Place a part."),
                checks: vec![littleguy_core::skill_gate::Check::Contains(String::from(
                    "placed",
                ))],
                differs: None,
            }],
            with_meta: BTreeMap::from([(String::from("zerg.dev/arm"), String::from("w"))]),
            without_meta: BTreeMap::from([(String::from("zerg.dev/arm"), String::from("o"))]),
            reason: String::from("draft 3"),
        };
        for (request, shape) in [
            (
                run,
                serde_json::json!({
                    "kind": "run_lesson_evals",
                    "lesson": "register-libraries-first",
                    "null_hypothesis": "I placed parts first.",
                    "evals": [{"task": "Place a part.", "checks": [{"contains": "placed"}]}],
                    "with_meta": {"zerg.dev/arm": "w"},
                    "without_meta": {"zerg.dev/arm": "o"},
                    "reason": "draft 3",
                }),
            ),
            (
                Request::LessonEvals {
                    lesson: String::from("l"),
                },
                serde_json::json!({"kind": "lesson_evals", "lesson": "l"}),
            ),
            (
                Request::CancelLessonEvals {
                    lesson: String::from("l"),
                },
                serde_json::json!({"kind": "cancel_lesson_evals", "lesson": "l"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&request).unwrap(), shape);
            assert_eq!(serde_json::from_value::<Request>(shape).unwrap(), request);
        }
        // An arm with no meta may leave its map out.
        let sparse = serde_json::json!({
            "kind": "run_lesson_evals", "lesson": "l", "null_hypothesis": "h",
            "evals": [], "with_meta": {"a": "b"}, "reason": "r",
        });
        assert!(matches!(
            serde_json::from_value::<Request>(sparse).unwrap(),
            Request::RunLessonEvals { without_meta, .. } if without_meta.is_empty()
        ));
        let answer = Response::LessonEvals {
            runs: vec![EvalRunEntry {
                id: 7,
                subject: String::from("lesson"),
                draft: None,
                name: String::from("lesson:l"),
                reason: String::from("draft 3"),
                state: String::from("queued"),
                trials: 0,
                margin: 0,
                with_mean: None,
                without_mean: None,
                note: None,
                created_ms: 1,
                finished_ms: None,
                evals: Vec::new(),
                draft_status: None,
                keeps_apart_as: None,
                session_evals: Vec::new(),
                evidence: None,
                cases: Vec::new(),
            }],
        };
        let wire = serde_json::to_value(&answer).unwrap();
        assert_eq!(wire["kind"], "lesson_evals");
        assert_eq!(wire["runs"][0]["subject"], "lesson");
        assert_eq!(wire["runs"][0]["name"], "lesson:l");
        assert_eq!(serde_json::from_value::<Response>(wire).unwrap(), answer);
    }

    /// ADR `skill-cases-come-from-real-work`: zerg mirrors these shapes.
    #[test]
    fn the_session_case_requests_and_answer_have_their_shape() {
        use littleguy_core::skill_gate::Check;
        let checks = vec![Check::Contains(String::from("what changed"))];
        for (request, shape) in [
            (
                Request::SessionCases { name: None },
                serde_json::json!({"kind": "session_cases"}),
            ),
            (
                Request::SessionCases {
                    name: Some(String::from("note")),
                },
                serde_json::json!({"kind": "session_cases", "name": "note"}),
            ),
            (
                Request::EditSessionCase {
                    id: littleguy_core::SessionCaseId::new(3),
                    task: String::from("t"),
                    checks: checks.clone(),
                },
                serde_json::json!({
                    "kind": "edit_session_case", "id": 3, "task": "t",
                    "checks": [{"contains": "what changed"}],
                }),
            ),
            (
                Request::DropSessionCase {
                    id: littleguy_core::SessionCaseId::new(3),
                },
                serde_json::json!({"kind": "drop_session_case", "id": 3}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&request).unwrap(), shape);
            assert_eq!(serde_json::from_value::<Request>(shape).unwrap(), request);
        }
        let answer = Response::SessionCases {
            cases: vec![SessionCaseEntry {
                id: littleguy_core::SessionCaseId::new(3),
                skill: String::from("note"),
                draft: None,
                kind: String::from("correction"),
                side: String::from("held_out"),
                task: String::from("t"),
                checks,
                quote: Some(String::from("start with what changed")),
                created_ms: 1,
            }],
        };
        let wire = serde_json::to_value(&answer).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"kind": "session_cases", "cases": [{
                "id": 3, "skill": "note", "kind": "correction", "side": "held_out",
                "task": "t", "checks": [{"contains": "what changed"}],
                "quote": "start with what changed", "created_ms": 1,
            }]})
        );
        assert_eq!(serde_json::from_value::<Response>(wire).unwrap(), answer);
    }

    /// ADR `a-kept-skill-improves`: zerg mirrors these shapes.
    #[test]
    fn the_improve_requests_and_answer_have_their_shape() {
        for (request, shape) in [
            (
                Request::SkillImprovements { name: None },
                serde_json::json!({"kind": "skill_improvements"}),
            ),
            (
                Request::ImproveSkill {
                    name: String::from("note"),
                    key: None,
                },
                serde_json::json!({"kind": "improve_skill", "name": "note"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&request).unwrap(), shape);
            assert_eq!(serde_json::from_value::<Request>(shape).unwrap(), request);
        }
        let answer = Response::SkillImprovements {
            skills: vec![SkillImproveEntry {
                name: String::from("note"),
                train: 4,
                held_out: 3,
                new_corrections: 2,
                has_run: true,
                trials: 195,
                max_trials: None,
                mean_trial_usd_micros: Some(900),
                blocked: None,
                uses: vec![CaseUse {
                    case: littleguy_core::SessionCaseId::new(3),
                    runs: 1,
                }],
            }],
            runs: Vec::new(),
        };
        let wire = serde_json::to_value(&answer).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"kind": "skill_improvements", "runs": [], "skills": [{
                "name": "note", "train": 4, "held_out": 3, "new_corrections": 2,
                "has_run": true, "trials": 195, "mean_trial_usd_micros": 900,
                "uses": [{"case": 3, "runs": 1}],
            }]})
        );
        assert_eq!(serde_json::from_value::<Response>(wire).unwrap(), answer);
    }

    #[test]
    fn the_held_memory_requests_round_trip() {
        for request in [
            Request::MemoryHeld,
            Request::MemoryKeep {
                id: 6,
                digest: String::from("ef56"),
            },
            Request::MemoryDrop { id: 6 },
            Request::MemoryEnded,
            Request::MemoryRestore { id: 7 },
            Request::MemoryEnd {
                block: String::from("memory"),
                text: String::from("Mark lives in Rome"),
            },
            Request::MemoryMerge {
                a: String::from("Mark"),
                b: String::from("the owner"),
            },
            Request::MemoryUnmerge {
                name: String::from("Mark"),
            },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        assert_eq!(
            serde_json::to_value(Request::MemoryDrop { id: 6 }).unwrap(),
            serde_json::json!({"kind": "memory_drop", "id": 6})
        );
        assert_eq!(
            serde_json::to_value(Request::MemoryEnd {
                block: String::from("memory"),
                text: String::from("Mark lives in Rome"),
            })
            .unwrap(),
            serde_json::json!({
                "kind": "memory_end", "block": "memory", "text": "Mark lives in Rome"
            }),
            "zerg sends this from the Elder Brain page"
        );
        assert_eq!(
            serde_json::to_value(Request::MemoryUnmerge {
                name: String::from("Mark")
            })
            .unwrap(),
            serde_json::json!({"kind": "memory_unmerge", "name": "Mark"})
        );
    }

    /// ADR `skills-consolidate-before-accept`, step 4: a kept skill is
    /// validated only on the model of its last gain, and an older daemon
    /// sends no validation.
    #[test]
    fn a_skill_is_validated_on_the_model_of_its_last_gain() {
        let on = |model: &str, cases_changed| SkillValidation {
            model: model.to_owned(),
            at_ms: 1,
            cases_changed,
            text_changed: false,
        };
        assert_eq!(
            SkillValidation::note(Some(&on("m1", false)), Some("m1")),
            (String::from("validated on m1"), true)
        );
        assert_eq!(
            SkillValidation::note(Some(&on("m1", false)), Some("m2")),
            (
                String::from("not validated on m2: last validated on m1"),
                false
            )
        );
        assert_eq!(
            SkillValidation::note(Some(&on("m1", true)), Some("m1")),
            (
                String::from("validated on m1, before its cases changed"),
                false
            )
        );
        let edited = SkillValidation {
            text_changed: true,
            ..on("m1", false)
        };
        assert_eq!(
            SkillValidation::note(Some(&edited), Some("m1")),
            (
                String::from("not validated: its text changed since it was validated on m1"),
                false
            )
        );
        assert_eq!(
            SkillValidation::note(None, Some("m2")),
            (String::from("not validated on m2"), false)
        );
        assert_eq!(
            SkillValidation::note(None, None),
            (String::from("not validated"), false)
        );
        let older: SkillEntry = serde_json::from_value(serde_json::json!({
            "name": "a", "description": "b", "body": "c", "author": null, "path": "p"
        }))
        .unwrap();
        assert_eq!(older.validated, None);
        let json = serde_json::to_value(on("m1", false)).unwrap();
        assert_eq!(json, serde_json::json!({"model": "m1", "at_ms": 1}));
    }

    #[test]
    fn the_consolidation_request_round_trips() {
        let json = serde_json::to_value(&Request::SkillConsolidation).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "skill_consolidation"}));
        let back: Request = serde_json::from_value(json).unwrap();
        assert_eq!(back, Request::SkillConsolidation);
        let answer = Response::SkillConsolidation {
            consolidation: Box::default(),
        };
        let text = serde_json::to_string(&answer).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&text).unwrap(), answer);
        let decline = Request::DeclineSkillMerge {
            digest: String::from("ab12"),
        };
        let json = serde_json::to_value(&decline).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "decline_skill_merge", "digest": "ab12"})
        );
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), decline);
    }

    /// Issue 313: a keyed optimize request has the shape that zerg sends.
    /// A request with no key has the old JSON shape. An empty key is not
    /// valid.
    #[test]
    fn an_optimize_request_takes_a_key() {
        let old: Request = serde_json::from_str(r#"{"kind":"prompt_optimize"}"#).unwrap();
        assert_eq!(old, Request::PromptOptimize { key: None });
        assert_eq!(
            serde_json::to_value(&old).unwrap(),
            serde_json::json!({"kind": "prompt_optimize"})
        );
        let keyed = Request::PromptOptimize {
            key: Some(MessageId::new("wake-7").unwrap()),
        };
        let wire = serde_json::json!({"kind": "prompt_optimize", "key": "wake-7"});
        assert_eq!(serde_json::to_value(&keyed).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Request>(wire).unwrap(), keyed);
        let empty = serde_json::json!({"kind": "prompt_optimize", "key": ""});
        assert!(serde_json::from_value::<Request>(empty).is_err());
    }

    #[test]
    fn a_measure_request_has_the_shape_that_zerg_sends() {
        let measure = Request::PromptMeasure {
            system: String::from("Be brief."),
            key: Some(MessageId::new("m-1").unwrap()),
        };
        let wire =
            serde_json::json!({"kind": "prompt_measure", "system": "Be brief.", "key": "m-1"});
        assert_eq!(serde_json::to_value(&measure).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Request>(wire).unwrap(), measure);
        // An estimate of an older release has no measure.
        let old = serde_json::json!({"train": 3, "held_out": 3, "trials": 9});
        let old: PromptEstimate = serde_json::from_value(old).unwrap();
        assert_eq!((old.measure_trials, old.measure_blocked), (0, None));
    }

    #[test]
    fn the_mutant_gate_requests_round_trip() {
        for request in [
            Request::MutantRuns {
                project: Some(String::from("app")),
            },
            Request::MutantRuns { project: None },
            Request::OpenMutantBranch { id: 6 },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            let back: Request = serde_json::from_str(&line).unwrap();
            assert_eq!(back, request, "{line}");
        }
        assert_eq!(
            serde_json::to_string(&Request::OpenMutantBranch { id: 6 }).unwrap(),
            r#"{"kind":"open_mutant_branch","id":6}"#
        );
    }

    /// zerg writes these names on its side.
    #[test]
    fn the_coach_requests_and_answers_keep_their_wire() {
        let quotes = Request::CoachQuotes {
            text: String::from("Be kind."),
            items: vec![CoachItem {
                id: String::from("reader"),
                ask: String::from("Who reads it?"),
            }],
        };
        let tidy = Request::CoachTidy {
            text: String::from("Be kind."),
            ask: String::from("Who reads it?"),
            answer: String::from("me"),
        };
        for (request, wire) in [
            (
                quotes,
                r#"{"kind":"coach_quotes","text":"Be kind.","items":[{"id":"reader","ask":"Who reads it?"}]}"#,
            ),
            (
                tidy,
                r#"{"kind":"coach_tidy","text":"Be kind.","ask":"Who reads it?","answer":"me"}"#,
            ),
            (
                Request::CoachRepeats {
                    text: String::from("Be kind."),
                    aside: Vec::new(),
                },
                r#"{"kind":"coach_repeats","text":"Be kind."}"#,
            ),
            (
                Request::CoachRepeats {
                    text: String::from("Be kind."),
                    aside: vec![littleguy_core::coach::repeats::Aside {
                        said_ms: vec![10, 20],
                        at_ms: 30,
                    }],
                },
                r#"{"kind":"coach_repeats","text":"Be kind.","aside":[{"said_ms":[10,20],"at_ms":30}]}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&request).unwrap(), wire);
            assert_eq!(serde_json::from_str::<Request>(wire).unwrap(), request);
        }
        let found = Response::CoachQuotes {
            quotes: vec![CoachQuote {
                id: String::from("reader"),
                quote: String::from("for me alone"),
            }],
        };
        let edit = Response::CoachTidy {
            edit: Some(CoachEdit {
                replace: String::from("kind"),
                with: String::from("kind to me"),
            }),
            why: None,
        };
        for (answer, wire) in [
            (
                found,
                r#"{"kind":"coach_quotes","quotes":[{"id":"reader","quote":"for me alone"}]}"#,
            ),
            (
                edit,
                r#"{"kind":"coach_tidy","edit":{"replace":"kind","with":"kind to me"}}"#,
            ),
            (
                Response::CoachRepeats {
                    read: 9,
                    repeats: vec![littleguy_core::coach::repeats::Repeat {
                        line: String::from("Be brief."),
                        said: vec![littleguy_core::coach::repeats::Said {
                            at_ms: 10,
                            quote: String::from("Too long"),
                        }],
                    }],
                },
                r#"{"kind":"coach_repeats","read":9,"repeats":[{"line":"Be brief.","said":[{"at_ms":10,"quote":"Too long"}]}]}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&answer).unwrap(), wire);
            assert_eq!(serde_json::from_str::<Response>(wire).unwrap(), answer);
        }
    }

    #[test]
    fn every_request_round_trips() {
        for request in [
            Request::Chat {
                message_id: String::from("m-1"),
                text: String::from("hello"),
            },
            Request::Pair {
                code: String::from("ABCD-1234"),
            },
            Request::Pairs,
            Request::Unpair {
                sender: String::from("discord:1"),
            },
            Request::Connect {
                integration: String::from("google"),
            },
            Request::Connections,
            Request::Reload,
            Request::OverlayActivate {
                version: 2,
                expected: None,
            },
            Request::OverlayActivate {
                version: 2,
                expected: Some(ExpectedPointer {
                    active: Some(1),
                    head: Some(4),
                }),
            },
            Request::OverlayActivate {
                version: 1,
                expected: Some(ExpectedPointer {
                    active: None,
                    head: None,
                }),
            },
            Request::OverlayRollback,
            Request::History,
            Request::Unread,
            Request::TabCounts,
            Request::MarkSeen {
                mark: SeenMark {
                    turns: 4,
                    tail: vec![7, 8, 9],
                },
                shown: 2,
            },
            Request::Thread,
            Request::NewConversation,
            Request::Skills,
            Request::DeclineSkill { draft: 3 },
            Request::KeepSkillApart { draft: 4 },
            Request::RetireSkill {
                name: String::from("deploy"),
            },
            Request::Plans,
            Request::SqlProfile,
            Request::Decide {
                decision: PlanDecision::DropIdea,
                id: 4,
            },
            Request::Decide {
                decision: PlanDecision::ReopenIdea,
                id: 5,
            },
            Request::Workspace,
            Request::WorkspaceFile {
                path: String::from("notes/a.md"),
            },
            Request::Disconnect {
                integration: String::from("google"),
                connection: String::from("c-1"),
            },
            Request::Approvals,
            Request::Approve { id: 3 },
            Request::Deny {
                id: 3,
                reason: Some(String::from("no")),
            },
            Request::Patches,
            Request::OpenPatch {
                id: 4,
                digest: String::from("ab12"),
            },
            Request::DeclinePatch {
                id: 4,
                reason: None,
            },
            Request::Scripts,
            Request::DeclineScript { id: 5 },
            Request::RetireScript {
                name: String::from("walk-repo"),
                sha256: None,
            },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        let chat = serde_json::to_value(Request::Pairs).unwrap();
        assert_eq!(chat, serde_json::json!({"kind": "pairs"}));
    }

    /// An answer names no count of a tab that is off, and an answer without
    /// one reads as off.
    #[test]
    fn the_tab_counts_round_trip() {
        assert_eq!(
            serde_json::to_string(&Request::TabCounts).unwrap(),
            r#"{"kind":"tab_counts"}"#
        );
        for (patches, wire) in [
            (None, r#"{"kind":"tab_counts","goals":1,"skills":2}"#),
            (
                Some(0),
                r#"{"kind":"tab_counts","goals":1,"skills":2,"patches":0}"#,
            ),
        ] {
            let answer = Response::TabCounts {
                goals: 1,
                skills: 2,
                patches,
                scripts: None,
            };
            assert_eq!(serde_json::to_string(&answer).unwrap(), wire);
            assert_eq!(serde_json::from_str::<Response>(wire).unwrap(), answer);
        }
    }

    #[test]
    fn the_requests_of_an_undo_round_trip() {
        for request in [
            Request::Undo {
                id: None,
                call: String::from("3:0"),
            },
            Request::Reconcile {
                id: 3,
                happened: Happened::NotRun,
            },
            Request::ReversibilityClear {
                tool: String::from("note"),
            },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
    }

    #[test]
    fn a_merge_across_agents_round_trips() {
        let request = Request::ProposeMerge {
            key: String::from("cluster"),
            sources: vec![OutsideSource {
                agent: String::from("bo"),
                name: String::from("mail"),
                description: String::from("Send a mail."),
                body: String::from("1. Send it."),
                record: littleguy_core::skill_overlap::Record {
                    trigger: String::from("a mail"),
                    steps: Vec::new(),
                    check: String::from("sent"),
                    boundary: String::from("no spam"),
                },
                kept_mean: Some(700),
                cases: Vec::new(),
                here: false,
            }],
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(line.contains(r#""kind":"propose_merge""#), "{line}");
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
    }

    /// A merged skill names its sources, and an entry of an older daemon
    /// with none still parses.
    #[test]
    fn a_skill_entry_names_what_it_merged() {
        let old = serde_json::json!({
            "name": "mail", "description": "Send a mail.", "body": "1. Send.",
            "author": null, "path": "/s/mail/SKILL.md",
        });
        let entry: SkillEntry = serde_json::from_value(old).unwrap();
        assert_eq!(entry.merged_from, []);
        let merged = SkillEntry {
            merged_from: vec![MergedSource {
                name: String::from("mail-out"),
                agent: Some(String::from("bo")),
            }],
            ..entry
        };
        let value = serde_json::to_value(&merged).unwrap();
        assert_eq!(
            value["merged_from"],
            serde_json::json!([{"name": "mail-out", "agent": "bo"}])
        );
        assert_eq!(serde_json::from_value::<SkillEntry>(value).unwrap(), merged);
    }

    /// An accept of a script names each flag that the owner clears, and
    /// an older client that sends none still parses (ADR
    /// `a-skill-is-vetted-for-its-use`).
    #[test]
    fn an_accept_script_round_trips_its_flags() {
        let flagged = Request::AcceptScript {
            id: 5,
            digest: String::from("cd34"),
            clear_flags: vec![String::from("sends_out@2")],
        };
        let line = serde_json::to_string(&flagged).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), flagged);
        let older = r#"{"kind":"accept_script","id":5,"digest":"cd34"}"#;
        let plain = Request::AcceptScript {
            id: 5,
            digest: String::from("cd34"),
            clear_flags: Vec::new(),
        };
        assert_eq!(serde_json::from_str::<Request>(older).unwrap(), plain);
        assert_eq!(serde_json::to_string(&plain).unwrap(), older);
    }

    #[test]
    fn the_spend_request_and_answer_round_trip() {
        let request = Request::Spend { since_ms: 1_700 };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"spend","since_ms":1700}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Spend {
            since_ms: 1_700,
            models: vec![ModelSpend {
                model: String::from("m"),
                calls: 2,
                input_tokens: 10,
                output_tokens: 3,
                cost_usd_micros: 40,
                unpriced_calls: 0,
            }],
            partial: true,
            threads: vec![ThreadSpend {
                thread: SubthreadId::new(3).unwrap(),
                name: String::from("Docs"),
                models: Vec::new(),
            }],
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
        // An answer of an older daemon names no `partial` and no thread.
        assert_eq!(
            serde_json::from_str::<Response>(r#"{"kind":"spend","since_ms":1,"models":[]}"#)
                .unwrap(),
            Response::Spend {
                since_ms: 1,
                models: Vec::new(),
                partial: false,
                threads: Vec::new(),
            }
        );
    }

    #[test]
    fn the_running_op_has_a_stable_wire_form() {
        let wire = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let asks = [
            (Request::Running, r#"{"kind":"running"}"#),
            (
                Request::StopRun {
                    run: OpRunId::new("a:s1").unwrap(),
                },
                r#"{"kind":"stop_run","run":"a:s1"}"#,
            ),
        ];
        for (request, text) in asks {
            assert_eq!(serde_json::to_value(&request).unwrap(), wire(text));
            assert_eq!(serde_json::from_str::<Request>(text).unwrap(), request);
        }
        let op = RunningOp {
            run: OpRunId::new("a:s1").unwrap(),
            since_ms: 30,
            about: None,
            message_id: None,
            stopping: false,
        };
        let answers = [
            (Response::Running { op: None }, r#"{"kind":"running"}"#),
            (
                Response::Running { op: Some(op) },
                r#"{"kind":"running","op":{"run":"a:s1","since_ms":30,"stopping":false}}"#,
            ),
        ];
        for (answer, text) in answers {
            assert_eq!(serde_json::to_value(&answer).unwrap(), wire(text));
            assert_eq!(serde_json::from_str::<Response>(text).unwrap(), answer);
        }
    }

    #[test]
    fn a_thread_open_accepts_partial_choices_and_names_bad_efforts() {
        let open = |model: serde_json::Value| {
            serde_json::from_value::<Request>(serde_json::json!({
                "kind":"subthread_open", "key":"k", "model":model
            }))
        };
        for value in [
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!({"reasoning":"high"}),
        ] {
            let Request::SubthreadOpen { model, .. } = open(value.clone()).unwrap() else {
                unreachable!()
            };
            assert_eq!(serde_json::to_value(model).unwrap(), value);
        }
        assert!(
            open(serde_json::json!({"reasoning":"hgh"}))
                .unwrap_err()
                .to_string()
                .contains("model.reasoning")
        );
    }

    #[test]
    fn a_thread_open_rejects_a_misspelled_model_field() {
        for model in [
            serde_json::json!({"modle":"x"}),
            serde_json::json!({"name":"x","reasning":"low"}),
        ] {
            let request = serde_json::json!({"kind":"subthread_open","key":"k","model":model});
            assert!(
                serde_json::from_value::<Request>(request)
                    .unwrap_err()
                    .to_string()
                    .contains("unknown field")
            );
        }
    }

    #[test]
    fn the_requests_of_the_side_threads_round_trip() {
        for request in [
            Request::Subthreads,
            Request::SubthreadShow {
                thread: SubthreadId::new(3).unwrap(),
            },
            Request::SubthreadOpen {
                key: String::from("k-1"),
                title: None,
                project: None,
                model: None,
            },
            Request::SubthreadOpen {
                key: String::from("k-2"),
                title: None,
                project: Some(String::from("app")),
                model: Some(ThreadModel {
                    provider: Some(littleguy_core::ModelProvider::Claude),
                    name: Some(String::from("claude-x")),
                    reasoning: Some(littleguy_core::ModelReasoning::High),
                }),
            },
            Request::SubthreadRename {
                thread: SubthreadId::new(3).unwrap(),
                title: String::from("Docs"),
            },
            Request::SubthreadArchive {
                thread: SubthreadId::new(3).unwrap(),
            },
            Request::SubthreadRestore {
                thread: SubthreadId::new(3).unwrap(),
            },
            Request::SubthreadUnanswered {
                thread: SubthreadId::new(3).unwrap(),
            },
            Request::SubthreadResend {
                thread: None,
                message: None,
            },
            Request::SubthreadResend {
                thread: Some(SubthreadId::new(3).unwrap()),
                message: Some(ThreadMessageId::new(7)),
            },
            Request::SubthreadDismiss {
                thread: SubthreadId::new(3).unwrap(),
                message: Some(ThreadMessageId::new(7)),
            },
            Request::InSubthread {
                thread: SubthreadId::new(3).unwrap(),
                request: Box::new(Request::ChatStream {
                    message_id: String::from("cli-1"),
                    text: String::from("hello"),
                    tools: true,
                }),
            },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
    }

    /// zerg reads these answers, so their wire form stays.
    #[test]
    fn the_answers_of_the_side_threads_round_trip() {
        let entry = SubthreadEntry {
            last_turn_failed: false,
            queued: 0,
            unanswered: 0,
            id: SubthreadId::new(3).unwrap(),
            title: None,
            phase: SubthreadPhase::Waiting,
            opener: SubthreadOpener::Owner,
            project: None,
            model: None,
            created_ms: 10,
            active_ms: 20,
            step: None,
        };
        assert_eq!(entry.name(), "Thread #3");
        let failed = SubthreadEntry {
            phase: SubthreadPhase::Idle,
            last_turn_failed: true,
            unanswered: 2,
            ..entry.clone()
        };
        let value = serde_json::to_value(&failed).unwrap();
        assert_eq!(value["last_turn_failed"], true);
        assert_eq!(value["unanswered"], 2);
        assert_eq!(
            serde_json::from_value::<SubthreadEntry>(value).unwrap(),
            failed
        );
        let shape = r#"{"id":3,"phase":"waiting","opener":"owner","created_ms":10,"active_ms":20}"#;
        for (answer, wire) in [
            (
                Response::Subthreads {
                    entries: vec![entry.clone()],
                },
                format!(r#"{{"kind":"subthreads","entries":[{shape}]}}"#),
            ),
            (
                Response::Subthread {
                    entry: entry.clone(),
                },
                format!(r#"{{"kind":"subthread","entry":{shape}}}"#),
            ),
            (
                Response::SubthreadUnanswered {
                    entries: vec![UnansweredMessage {
                        id: ThreadMessageId::new(7),
                        text: String::from("pull main"),
                        error: String::from("HTTP 400"),
                        at_ms: 9,
                    }],
                },
                String::from(
                    r#"{"kind":"subthread_unanswered","entries":[{"id":7,"text":"pull main","error":"HTTP 400","at_ms":9}]}"#,
                ),
            ),
            (
                Response::SubthreadsResent {
                    messages: 2,
                    threads: vec![entry],
                },
                format!(r#"{{"kind":"subthreads_resent","messages":2,"threads":[{shape}]}}"#),
            ),
        ] {
            assert_eq!(serde_json::to_string(&answer).unwrap(), wire);
            assert_eq!(serde_json::from_str::<Response>(&wire).unwrap(), answer);
        }
        let step = SubthreadStep {
            number: 2,
            about: String::from("Running make"),
            since_ms: 30,
        };
        let wire = r#"{"number":2,"about":"Running make","since_ms":30}"#;
        assert_eq!(serde_json::to_string(&step).unwrap(), wire);
        assert_eq!(serde_json::from_str::<SubthreadStep>(wire).unwrap(), step);
    }

    #[test]
    fn the_ahead_request_and_answer_round_trip() {
        let request = Request::Ahead { hours: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"ahead"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::Ahead { hours: Some(6) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Ahead {
            now_ms: 1_000,
            hours: 6,
            timer_ms: Some(2_000),
            heartbeat: Some(AheadBeat {
                every_minutes: 60,
                quiet: Some(String::from("22:00-08:00")),
                timezone: String::from("UTC"),
                research: true,
            }),
            entries: vec![littleguy_core::ahead::Entry {
                at_ms: 2_000,
                reason: littleguy_core::ahead::Reason::Heartbeat,
                id: None,
                slot: None,
                about: String::new(),
                spends: Some(false),
            }],
            cancelled: vec![littleguy_core::ahead::Entry {
                at_ms: 3_000,
                reason: littleguy_core::ahead::Reason::Booked,
                id: Some(4),
                slot: None,
                about: String::from("the deploy"),
                spends: None,
            }],
            calendar: Some(String::from("c0ffee")),
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_diary_request_and_answer_round_trip() {
        let request = Request::Diary { days: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"diary"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::Diary { days: Some(14) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Diary {
            now_ms: 1_000,
            zone: String::from("UTC"),
            partial: false,
            days: vec![littleguy_core::diary::Day::new(
                String::from("Thu 2026-12-10"),
                0,
                86_400_000,
            )],
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(
            !line.contains("partial"),
            "a whole diary leaves the flag out"
        );
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_find_request_and_answer_round_trip() {
        let request = Request::FindPast {
            words: String::from("the dentist"),
        };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"find_past","words":"the dentist"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::FoundPast {
            phrase: String::from("the dentist"),
            hits: vec![littleguy_core::find::Hit {
                conversation: 3,
                seq: 7,
                at_ms: 1_000,
                live: false,
                snippet: littleguy_core::find::Snippet {
                    before: String::from("book "),
                    hit: String::from("the dentist"),
                    after: String::new(),
                    cut_before: false,
                    cut_after: true,
                },
            }],
            more: false,
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(!line.contains("more"), "a whole list leaves the flag out");
        assert!(!line.contains("live"), "a past conversation leaves it out");
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_reversibility_request_and_answer_round_trip() {
        let request = Request::Reversibility;
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"reversibility"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Reversibility {
            mode: String::from("off"),
            counters: None,
            demoted: Vec::new(),
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(!line.contains("counters"), "no counters leave them out");
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
        let mut counters = autumn_harvest_agent::reversibility::RevCounters::default();
        counters.would_ask.write_irreversible = 2;
        counters.shadow_starts = 1;
        let answer = Response::Reversibility {
            mode: String::from("shadow"),
            counters: Some(Box::new(counters)),
            demoted: vec![DemotedTool {
                tool: String::from("note"),
                violations: 1,
            }],
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_shelf_request_and_answer_round_trip() {
        let request = Request::Shelf { days: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"shelf"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::Shelf { days: Some(7) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Shelf {
            now_ms: 1_000,
            days: 28,
            partial: false,
            catalog: true,
            shelf: littleguy_core::shelf::tally(
                &[littleguy_core::shelf::Kept {
                    name: String::from("triage"),
                    changed_ms: Some(0),
                    listed: true,
                    listing_chars: 30,
                }],
                &[],
                500,
                1_000,
            ),
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(!line.contains("partial"), "a whole window leaves it out");
        assert!(line.contains(r#""standing":"idle""#));
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn a_try_says_how_often_a_reflex_would_have_spoken() {
        let words = |spoke, tasks, whole| {
            let calls = Vec::new();
            let name = String::from("linker");
            ReflexTry {
                name,
                spoke,
                tasks,
                whole,
                calls,
            }
            .words()
        };
        assert!(words(0, 0, true).contains("no past task"));
        assert!(words(0, 9, true).contains("none of the 9 past tasks"));
        let some = words(6, 212, true);
        assert!(some.contains("6 of the 212 past tasks"), "{some}");
        assert!(!some.contains("out of time"));
        assert!(words(6, 212, false).contains("out of time"));
        let call = PastMatch {
            at_ms: 1_767_225_600_000,
            tool: String::from("run_code"),
            text: String::from("cargo test"),
        };
        assert_eq!(call.line(), "2026-01-01, run_code: cargo test");
    }

    #[test]
    fn the_reflex_requests_and_answer_round_trip() {
        use littleguy_core::reflex_verdict::{Arms, Switch, Verdict};

        for (request, wire) in [
            (Request::Reflexes, r#"{"kind":"reflexes"}"#),
            (
                Request::SetReflex {
                    name: String::from("index"),
                    switch: Switch::Kept,
                },
                r#"{"kind":"set_reflex","name":"index","switch":"always"}"#,
            ),
            (
                Request::TryReflex {
                    name: String::from("index"),
                },
                r#"{"kind":"try_reflex","name":"index"}"#,
            ),
            (
                Request::TryDraftReflexes { draft: 7 },
                r#"{"kind":"try_draft_reflexes","draft":7}"#,
            ),
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(line, wire);
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        let answer = Response::Reflexes {
            reflexes: vec![ReflexView {
                name: String::from("index"),
                when: String::from("w"),
                then: String::from("t"),
                expect: String::from("e"),
                switch: Switch::On,
                verdict: Verdict::Measuring,
                arms: Arms::default(),
                young: 1,
                chars: 40,
            }],
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(line.contains(r#""switch":"measured","verdict":"measuring""#));
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_sources_request_and_answer_round_trip() {
        let request = Request::Sources { days: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"sources"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::Sources { days: Some(7) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Sources {
            now_ms: 1_000,
            days: 14,
            partial: false,
            sources: littleguy_core::sources::tally(
                &[littleguy_core::sources::HostReads {
                    host: String::from("arxiv.org"),
                    pages: 3,
                    thin: 0,
                    last_ms: 900,
                }],
                Vec::new(),
            ),
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(!line.contains("partial"), "a whole window leaves it out");
        assert!(line.contains(r#""verdict":"too_few""#));
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_brief_wait_request_and_answer_round_trip() {
        let request = Request::BriefWait { days: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"brief_wait"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::BriefWait { days: Some(14) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::BriefWait {
            now_ms: 1_000,
            days: 28,
            partial: false,
            brief: None,
            wait: littleguy_core::brief_wait::tally(&[littleguy_core::brief_wait::Day {
                date: String::from("2026-12-14"),
                brief: 450,
                moved: false,
                turns: vec![550],
            }]),
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(!line.contains("partial"), "a whole window leaves it out");
        assert!(!line.contains("\"brief\":{"), "no brief leaves it out");
        assert!(!line.contains("moved"), "a brief on its slot leaves it out");
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_rhythm_request_and_answer_round_trip() {
        let request = Request::Rhythm { days: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"rhythm"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::Rhythm { days: Some(60) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Rhythm {
            now_ms: 1_000,
            zone: String::from("UTC"),
            days: 28,
            partial: false,
            rhythm: littleguy_core::rhythm::tally(&[(0, 9), (6, 23)], 7),
            heartbeat: None,
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(!line.contains("partial"), "a whole window leaves it out");
        assert!(!line.contains("heartbeat"), "no heartbeat leaves it out");
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_lately_request_and_answer_round_trip() {
        let request = Request::Lately { hours: None };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(line, r#"{"kind":"lately"}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let request = Request::Lately { hours: Some(6) };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let answer = Response::Lately {
            now_ms: 1_000,
            hours: 6,
            partial: false,
            tallies: vec![littleguy_core::lately::Tally {
                kind: String::from("heartbeat"),
                ran: 2,
                quiet: 1,
                longest_minutes: 3,
            }],
            ticks: vec![littleguy_core::lately::Tick {
                kind: String::from("heartbeat"),
                due_ms: 500,
                seen_ms: 900,
                outcome: String::from("ran"),
            }],
        };
        let line = serde_json::to_string(&answer).unwrap();
        assert!(
            !line.contains("partial"),
            "a whole list leaves the flag out"
        );
        assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), answer);
    }

    #[test]
    fn the_memory_requests_round_trip() {
        for request in [
            Request::MemoryHealth,
            Request::MemoryNodes {
                label: String::from("Fact"),
                limit: Some(5),
            },
            Request::MemoryNodes {
                label: String::from("Fact"),
                limit: None,
            },
            Request::MemoryNode { id: 12 },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        assert_eq!(
            serde_json::to_value(Request::MemoryHealth).unwrap(),
            serde_json::json!({"kind": "memory_health"})
        );
    }

    #[test]
    fn the_disk_requests_keep_their_wire() {
        assert_eq!(
            serde_json::to_value(Request::Disk).unwrap(),
            serde_json::json!({"kind": "disk"})
        );
        assert_eq!(
            serde_json::from_value::<Request>(serde_json::json!({"kind": "disk_sweep"})).unwrap(),
            Request::DiskSweep {
                scope: crate::disk::SweepScope::Stale
            }
        );
        assert_eq!(
            serde_json::to_value(Request::DiskSweep {
                scope: crate::disk::SweepScope::Idle
            })
            .unwrap(),
            serde_json::json!({"kind": "disk_sweep", "scope": "idle"})
        );
    }

    #[test]
    fn the_owner_script_requests_round_trip_and_keep_old_wire() {
        let add = |replace: Option<&str>| Request::AddScript {
            name: String::from("walk-repo"),
            runtime: String::from("sh"),
            description: String::from("Walk."),
            code: String::from("echo hi\n"),
            replace: replace.map(String::from),
        };
        let retire = |sha256: Option<&str>| Request::RetireScript {
            name: String::from("walk-repo"),
            sha256: sha256.map(String::from),
        };
        for request in [
            add(None),
            add(Some("ef56")),
            retire(None),
            retire(Some("ef56")),
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        // An older caller sends no hash, and its line stays the same.
        assert_eq!(
            serde_json::to_value(retire(None)).unwrap(),
            serde_json::json!({"kind": "retire_script", "name": "walk-repo"})
        );
        assert_eq!(
            serde_json::to_value(add(None)).unwrap()["replace"],
            serde_json::Value::Null
        );
    }
}
