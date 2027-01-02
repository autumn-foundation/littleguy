//! The client side of the socket: `lg chat`, `lg pair`, `lg pairs` and
//! `lg unpair` send one request each and print the answer.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use littleguy_core::code_text;
use littleguy_core::plural::{counted, noun};
use std::fmt::Write as _;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::local;
use crate::protocol::{
    ApprovalEntry, ConnectNeed, ConnectionEntry, GoalEntry, HeldSections, IdeaEntry,
    MAX_REQUEST_BYTES, OverlayEntry, PairEntry, Request, Response, Speaker, Turn, WorkspaceEntry,
    too_long,
};
use crate::protocol::{ConversationEntry, PastTurn};
use crate::protocol::{InvalidSkill, PatchEntry, SkillDraftEntry, SkillEntry};
use crate::protocol::{
    ModelSpend, SubthreadEntry, SubthreadOpener, ThreadSpend, UnansweredMessage,
};
use crate::protocol::{ScriptDraftEntry, ScriptEntry, ScriptRunEntry};

/// The prefix of each message id of the web and the CLI. The history shows
/// only the turns whose key starts with it.
pub const MESSAGE_ID_PREFIX: &str = "cli-";

/// A fresh message id: the clock in nanoseconds and the process id.
#[must_use]
pub fn fresh_message_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{MESSAGE_ID_PREFIX}{nanos}-{}", std::process::id())
}

/// The prefix of the key of a message that the owner names with
/// `--message-id` (issue #286). It starts with [`MESSAGE_ID_PREFIX`], so the
/// history counts the message. A digit follows the prefix of a fresh id, and
/// `acp-` follows it in an editor id. So a named key never equals those keys.
pub const NAMED_PREFIX: &str = "cli-id-";

/// The op key of a message from `lg chat` or `lg run`: [`NAMED_PREFIX`] and
/// the id that the owner names, or else a fresh id.
///
/// # Errors
///
/// Returns an error that names `--message-id` when the id is not a valid
/// id, or the key is longer than [`littleguy_core::ids::MAX_ID_BYTES`].
pub fn message_key(named: Option<String>) -> Result<String> {
    use littleguy_core::ids::MAX_ID_BYTES;
    let Some(named) = named else {
        return Ok(fresh_message_id());
    };
    let key = format!("{NAMED_PREFIX}{named}");
    if key.len() > MAX_ID_BYTES {
        bail!(
            "--message-id is longer than {} bytes",
            MAX_ID_BYTES - NAMED_PREFIX.len()
        );
    }
    littleguy_core::MessageId::new(named.as_str()).context("--message-id")?;
    Ok(key)
}

/// How long a client waits for a daemon that is starting. `lg serve &`
/// opens its socket a few hundred milliseconds after it starts, and a
/// command right after it must not fail.
pub const DAEMON_START_WAIT: Duration = Duration::from_secs(3);

/// The pause between two tries to reach a daemon that is starting.
const RETRY_PAUSE: Duration = Duration::from_millis(50);

/// Sends `request` to the daemon on `socket` and returns its answer. It
/// waits up to [`DAEMON_START_WAIT`] for a daemon that is starting.
///
/// The client does not send a request line above [`MAX_REQUEST_BYTES`].
/// It returns the error that the daemon gives for that line (issue #126).
///
/// # Errors
///
/// Returns an error when no daemon answers, or the answer is not valid.
pub async fn send(socket: &Path, request: &Request) -> Result<Response> {
    send_within(socket, request, DAEMON_START_WAIT).await
}

/// Connects to the daemon on `socket`. While the daemon may be starting,
/// it tries again for up to `wait`.
pub async fn connect(socket: &Path, wait: Duration) -> Result<local::Stream> {
    let started = Instant::now();
    loop {
        match local::connect(socket).await {
            Ok(stream) => return Ok(stream),
            Err(error) if local::may_be_starting(&error) && started.elapsed() < wait => {
                tokio::time::sleep(RETRY_PAUSE).await;
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "no daemon answers on {} (waited {:.1}s). Start one with `lg serve`, \
                         or read its log if it stopped",
                        socket.display(),
                        started.elapsed().as_secs_f64()
                    )
                });
            }
        }
    }
}

/// [`send`] with its own wait for a daemon that is starting.
///
/// # Errors
///
/// Returns an error when no daemon answers within `wait`, or the answer is
/// not valid.
pub async fn send_within(socket: &Path, request: &Request, wait: Duration) -> Result<Response> {
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    if line.len() > MAX_REQUEST_BYTES {
        return Ok(Response::Error {
            message: too_long(),
        });
    }
    exchange(socket, &line, wait).await
}

/// Sends one request `line` to the daemon on `socket` and reads the answer.
/// It waits up to `wait` for a daemon that is starting.
///
/// `line` must end with a newline. On Windows nothing else tells the daemon
/// that the line is whole.
///
/// The daemon can answer and close before it reads the whole line. Then
/// the write fails, but the answer can still arrive. So the client reads
/// the answer first. A failed write is the error only if no answer
/// arrives.
///
/// # Errors
///
/// Returns an error when no daemon answers within `wait`, or the answer is
/// not valid.
pub async fn exchange(socket: &Path, line: &[u8], wait: Duration) -> Result<Response> {
    let stream = connect(socket, wait).await?;
    let (read, mut write) = stream.into_split();
    let sent = write.write_all(line).await;
    // On Unix the drop closes the write side. The daemon then reads the end
    // of file, also after a failed write. So the daemon always answers, and
    // the read below does not wait forever. On Windows a write fails only
    // when the daemon closed the pipe, and then the read ends too.
    drop(write);
    let mut answer = String::new();
    let read = BufReader::new(read).read_line(&mut answer).await;
    if !answer.ends_with('\n') {
        sent.context("sending the message")?;
        read.context("reading the answer")?;
        if answer.is_empty() {
            bail!("the daemon closed the connection without an answer");
        }
    }
    serde_json::from_str(&answer).context("the answer is not valid")
}

/// Writes `version` of an overlay for a person: `vN`, or `none`.
#[must_use]
pub fn show_version(version: Option<u64>) -> String {
    version.map_or_else(|| String::from("none"), |version| format!("v{version}"))
}

/// The entries that left a memory block, one per line, newest first.
fn render_left(entries: &[crate::protocol::LeftEntry]) -> String {
    if entries.is_empty() {
        return String::from("no entry left a memory block");
    }
    entries
        .iter()
        .map(|left| {
            let mut line = format!("[{}] {}", left.block, left.entry);
            if let Some(new) = &left.replaced_by {
                let _ = write!(line, " -> {new}");
            }
            if !left.labels.is_empty() {
                let _ = write!(line, " (labels: {})", left.labels.join(", "));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `lg memory held` prints: each write that waits, oldest first.
/// The text is outside text, so each line says so.
fn render_held(entries: &[crate::protocol::HeldItem]) -> String {
    if entries.is_empty() {
        return String::from("no memory write waits for you");
    }
    entries
        .iter()
        .map(render_held_item)
        .collect::<Vec<_>>()
        .join("\n")
}

/// One held entry: its id, block, edit and text.
#[must_use]
pub fn render_held_item(item: &crate::protocol::HeldItem) -> String {
    let at = jiff::Timestamp::from_millisecond(item.at_ms)
        .map(|at| at.strftime("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let mut line = format!(
        "held {} ({}, {} from a {}, {at}): ",
        item.id, item.block, item.edit, item.source
    );
    match (item.edit.as_str(), &item.old) {
        ("remove", Some(old)) => line.push_str(old),
        (_, Some(old)) => {
            let _ = write!(line, "{old} -> {}", item.text);
        }
        _ => line.push_str(&item.text),
    }
    if !item.labels.is_empty() {
        let _ = write!(line, " (labels: {})", item.labels.join(", "));
    }
    line
}

/// What `lg memory ended` prints: each end, newest first.
fn render_ended(ends: &[crate::protocol::EndItem]) -> String {
    if ends.is_empty() {
        return String::from("no fact ended in the last 30 days");
    }
    ends.iter()
        .map(|end| {
            let at = jiff::Timestamp::from_millisecond(end.at_ms)
                .map(|at| at.strftime("%Y-%m-%d").to_string())
                .unwrap_or_default();
            let restored = if end.restored { ", restored" } else { "" };
            format!(
                "end {} ({}, {at}{restored}): {} -- ended by: {}",
                end.id, end.block, end.entry, end.ended_by
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The lines under a recalled finding: what its quote leaves out, and its
/// quote when `text` does not show it. The support pass can keep a better
/// quote than the one in the text. Both are outside text, so each stays on
/// one line and shows each control character as a mark.
fn grounding_lines(hit: &crate::protocol::RecallHit) -> String {
    let shown = littleguy_core::quote::split(&hit.text).quote;
    let quote = hit.quote.as_ref().filter(|_| hit.quote != shown);
    [("missing", hit.missing.as_ref()), ("quote", quote)]
        .into_iter()
        .filter_map(|(name, value)| {
            let value = one_line(value?);
            Some(format!("\n  {name}: {value}"))
        })
        .collect()
}

/// What `lg recall` prints: one line per hit, best first. A finding shows
/// its support grade before its text, so a weak one does not read as an
/// ordinary hit (issue #328).
fn render_recalled(
    hits: &[crate::protocol::RecallHit],
    dropped: Option<&crate::protocol::RecallDropped>,
) -> String {
    let note = dropped
        .filter(|dropped| dropped.floor + dropped.gate > 0 || dropped.skipped)
        .map(|dropped| {
            let skipped = if dropped.skipped {
                "; the gate did not answer"
            } else {
                ""
            };
            format!(
                "(dropped {} under the floor, {} that did not fit{skipped})",
                dropped.floor, dropped.gate
            )
        });
    if hits.is_empty() {
        return note.map_or_else(
            || String::from("nothing found"),
            |note| format!("nothing found {note}"),
        );
    }
    let rows = hits
        .iter()
        .map(|hit| {
            let old = if hit.current { "" } else { " (not current)" };
            // An undated fact was added at or before its time.
            let before = if hit.undated { " at or before" } else { "" };
            let at = hit
                .at
                .as_deref()
                .map_or_else(String::new, |at| format!("{before} {at}"));
            // A hit of the entity graph names the entity that reached it.
            let through = hit
                .via
                .as_ref()
                .map_or_else(String::new, |via| format!(" (through {})", via.entity));
            let support = hit.support.as_deref().map_or_else(String::new, |support| {
                format!(" (support: {})", code_text::text(support))
            });
            let disputed = if hit.disputed { " (disputed)" } else { "" };
            let grounding = grounding_lines(hit);
            format!(
                "[{}{at}{old}{support}{disputed}] {}{through}{grounding}",
                hit.kind, hit.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    note.map_or_else(|| rows.clone(), |note| format!("{rows}\n{note}"))
}

/// The text that `lg chat` prints, and whether the command succeeded.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one arm per response, and the arms read best as one match"
)]
pub fn render(response: &Response) -> (String, bool) {
    match response {
        Response::Reply { text, .. }
        | Response::MemoryMerged { text }
        | Response::Noted { text } => (text.clone(), true),
        Response::Duplicate { last_answer } => (
            format!(
                "(already delivered) {}",
                last_answer.as_deref().unwrap_or("no answer yet")
            ),
            true,
        ),
        Response::NoAnswer { reason } => (format!("no answer: {reason}"), false),
        Response::Pairing { .. } => (String::from("this sender is not paired"), false),
        Response::Dropped => (String::from("the daemon dropped the message"), false),
        Response::Paired { sender } => (format!("paired {sender}"), true),
        Response::Pairs { entries } => (render_pairs(entries), true),
        Response::Subthreads { entries } => (render_subthreads(entries), true),
        Response::Subthread { entry } => (subthread_line(entry), true),
        Response::SubthreadUnanswered { entries } => (render_unanswered(entries), true),
        Response::SubthreadsGoOn { threads } => (render_going_on(threads), true),
        Response::SubthreadsResent { messages, threads } => {
            (render_resent(*messages, threads), true)
        }
        Response::Unpaired { removed: true } => (String::from("unpaired"), true),
        Response::ConnectLink { link } => (
            format!("Open this link in a browser on this machine:\n{link}"),
            true,
        ),
        Response::Connections { entries } => (render_connections(entries), true),
        Response::Disconnected { removed: true } => (String::from("disconnected"), true),
        Response::Disconnected { removed: false } => {
            (String::from("no connection has that id"), false)
        }
        Response::Unpaired { removed: false } => (
            String::from("no paired sender has that id. A sender from the config file stays"),
            false,
        ),
        Response::Waiting {
            approval,
            connect: Some(need),
        } => (
            format!(
                "request #{approval} waits for an account. {}",
                connect_steps(*approval, need, SHOWS_THE_ANSWER)
            ),
            true,
        ),
        Response::Busy {
            approval,
            connect: Some(need),
        } => (
            format!(
                "the assistant waits for an account on request #{approval}. {}",
                connect_steps(*approval, need, SHOWS_THE_ANSWER)
            ),
            false,
        ),
        Response::Waiting {
            approval,
            connect: None,
        } => (
            format!(
                "waiting for approval of request #{approval}. Run `lg approvals` to read it, \
                 then `lg approve {approval}` or `lg deny {approval}`"
            ),
            true,
        ),
        Response::Busy {
            approval,
            connect: None,
        } => (
            format!(
                "the assistant waits for a decision on request #{approval}. Decide it first \
                 with `lg approve {approval}` or `lg deny {approval}`"
            ),
            false,
        ),
        Response::Approvals { entries } => (render_approvals(entries), true),
        Response::Cleared => (
            String::from("a new conversation starts. Memory, notes and the workspace stay"),
            true,
        ),
        Response::Decided { approval } => (
            format!("decided request #{approval}. The answer went to the requester"),
            true,
        ),
        Response::Proposed { version, overlay } => (
            format!(
                "proposed overlay version {version}. It is not active.\n{overlay}\n\
                 Run `lg refine activate {version}` to use it"
            ),
            true,
        ),
        Response::Kept => (
            String::from("the proposer kept the active overlay. Nothing was stored"),
            true,
        ),
        Response::PromptCases {
            cases,
            runs,
            estimate,
        } => (
            crate::client_prompts::render_cases(cases, runs, estimate),
            true,
        ),
        Response::PromptCaseDraft { task, checks } => {
            (crate::client_prompts::render_draft(task, checks), true)
        }
        Response::CoachQuotes { quotes } => (
            if quotes.is_empty() {
                String::from("no words of the text cover an item")
            } else {
                quotes
                    .iter()
                    .map(|found| format!("{}: \"{}\"", found.id, found.quote))
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            true,
        ),
        Response::CoachTidy { edit, why } => (
            edit.as_ref().map_or_else(
                || format!("no edit: {}", why.as_deref().unwrap_or("no reason")),
                |edit| format!("- {}\n+ {}", edit.replace, edit.with),
            ),
            true,
        ),
        Response::CoachRepeats { read, repeats } => (render_repeats(*read, repeats), true),
        Response::PromptRunQueued { id } => (
            format!(
                "prompt run {id} waits. It runs beside the assistant. \
                 Run `lg refine run {id}` to follow it"
            ),
            true,
        ),
        Response::PromptRun {
            run,
            report,
            trials,
        } => (crate::client_prompts::render_run(run, report, trials), true),
        Response::Overlays {
            active, entries, ..
        } => (render_overlays(*active, entries), true),
        Response::Overlay { entry, overlay } => {
            (format!("{}\n{overlay}", render_overlay_line(entry)), true)
        }
        Response::OverlayStored { version } => (
            format!(
                "stored overlay version {version}. It is not active. \
                 Run `lg refine activate {version}` to use it"
            ),
            true,
        ),
        Response::OverlayActive {
            version, previous, ..
        } => (
            match previous {
                Some(previous) if previous != version => format!(
                    "the assistant runs on overlay version {version} from its next message \
                     (was {previous})"
                ),
                _ => {
                    format!("the assistant runs on overlay version {version} from its next message")
                }
            },
            true,
        ),
        Response::OverlayMoved {
            version, active, ..
        } => (
            format!(
                "the overlay pointer moved after you read it, and {} is active now, \
                 so version {version} is not active. Nothing changed. \
                 Run `lg refine list` and decide again",
                show_version(*active),
            ),
            false,
        ),
        Response::Reloaded {
            applied,
            restart,
            notes,
            held,
        } => (render_reload(applied, restart, notes, held.as_ref()), true),
        Response::History { turns } | Response::EditorReplay { turns, .. } => {
            (render_history(turns), true)
        }
        Response::Unread { count } => (format!("{count} new from littleguy"), true),
        Response::TabCounts {
            goals,
            skills,
            patches,
            scripts,
        } => (render_tab_counts(*goals, *skills, *patches, *scripts), true),
        Response::Seen => (String::from("marked as seen"), true),
        Response::Thread { turns, earlier, .. } => (render_thread(turns, earlier), true),
        Response::Answered => (String::from("the editor answer is in"), true),
        Response::EditorThread { joined: true } => (
            String::from("the thread is in the conversation that goes on"),
            true,
        ),
        Response::EditorThread { joined: false } => (
            String::from("the thread has no message in the conversation that goes on"),
            true,
        ),
        Response::Stopped { stopped: true } => (String::from("the op stops"), true),
        Response::Stopped { stopped: false } => (String::from("that op does not run"), true),
        Response::Running { op: None } => (String::from("nothing runs now"), true),
        Response::Running { op: Some(op) } => (
            op.about
                .clone()
                .unwrap_or_else(|| String::from("the assistant thinks")),
            true,
        ),
        Response::Conversations {
            entries,
            keep_days,
            partial,
            owner,
        } => (
            render_conversations(entries, *keep_days, *partial, owner.as_deref()),
            true,
        ),
        Response::Conversation { turns, .. } => (render_past(turns), true),
        Response::FoundPast { phrase, hits, more } => (render_found(phrase, hits, *more), true),
        Response::Workspace { files } => (render_workspace(files), true),
        Response::Plans {
            goals,
            ideas,
            answered,
        } => (render_plans(goals, ideas, answered), true),
        Response::SqlProfile { profile } => (render_sql(profile), true),
        Response::Spend {
            models,
            partial,
            threads,
            ..
        } => (render_spend(models, threads, *partial), true),
        Response::Ahead {
            now_ms,
            hours,
            timer_ms,
            heartbeat,
            entries,
            ..
        } => (
            render_ahead(*now_ms, *hours, *timer_ms, heartbeat.as_ref(), entries),
            true,
        ),
        Response::Lately {
            now_ms,
            hours,
            partial,
            tallies,
            ticks,
        } => (
            render_lately(*now_ms, *hours, *partial, tallies, ticks),
            true,
        ),
        Response::Diary {
            zone,
            partial,
            days,
            ..
        } => (render_diary(zone, *partial, days), true),
        Response::Rhythm {
            zone,
            days,
            partial,
            rhythm,
            heartbeat,
            ..
        } => (
            render_rhythm(zone, *days, *partial, rhythm, heartbeat.as_ref()),
            true,
        ),
        Response::Reversibility {
            mode,
            counters,
            demoted,
        } => (
            render_reversibility(mode, counters.as_deref(), demoted),
            true,
        ),
        Response::Reflexes { reflexes } => (render_reflexes(reflexes), true),
        Response::Shelf {
            now_ms,
            days,
            partial,
            catalog,
            shelf,
        } => (
            render_shelf(*now_ms, *days, *partial, *catalog, shelf),
            true,
        ),
        Response::Sources {
            now_ms,
            days,
            partial,
            sources,
        } => (render_sources(*now_ms, *days, *partial, sources), true),
        Response::BriefWait {
            days,
            partial,
            brief,
            wait,
            ..
        } => (
            render_brief_wait(*days, *partial, brief.as_ref(), wait),
            true,
        ),
        Response::Notes { notes } => (
            if notes.is_empty() {
                String::from("no notes")
            } else {
                notes
                    .iter()
                    .map(|note| format!("{} ({} chars)", note.name, note.text.chars().count()))
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            true,
        ),
        Response::MemoryLeft { entries } => (render_left(entries), true),
        Response::MemoryHeld { entries } => (render_held(entries), true),
        Response::MemoryEnded { ends } => (render_ended(ends), true),
        Response::Recalled { hits, dropped } => (render_recalled(hits, dropped.as_ref()), true),
        Response::MemoryHealth { health } => (crate::memory_health::render(health), true),
        Response::Disk { disk } => (crate::disk::render(disk), true),
        Response::MemoryNodes { label, nodes } => {
            (crate::memory_health::render_nodes(label, nodes), true)
        }
        Response::MemoryNode { node: Some(node) } => (
            serde_json::to_string_pretty(node).unwrap_or_else(|error| error.to_string()),
            true,
        ),
        Response::MemoryNode { node: None } => (String::from("no current node has this id"), false),
        Response::Skills {
            skills,
            invalid,
            drafts,
            gate,
            chains,
            metaskill,
            sync_failure,
            ..
        } => {
            let listed = render_skills(skills, invalid, drafts, gate.as_deref());
            // A failed sync goes first: the assistant runs on an older
            // skill set until it clears. Each risky path of the kept
            // library comes after the skills, one per line (ADR
            // `a-skill-is-vetted-for-its-use`). The metaskill line goes
            // last.
            let lines: Vec<String> = sync_failure
                .iter()
                .map(|failure| format!("error: {failure}"))
                .chain(std::iter::once(listed))
                .filter(|listed| !listed.is_empty())
                .chain(
                    chains
                        .iter()
                        .map(|chain| format!("chain {}", chain.words())),
                )
                .chain(metaskill.iter().map(|metaskill| metaskill_line(metaskill)))
                .collect();
            (lines.join("\n"), true)
        }
        Response::Metaskill { metaskill } => (render_metaskill(metaskill), true),
        Response::SessionCases { cases } => (render_session_cases(cases), true),
        Response::SkillImprovements { skills, runs } => (
            crate::client_prompts::render_improvements(skills, runs),
            true,
        ),
        Response::KeptVets { vets, unread } => (render_kept_vets(vets, unread), true),
        Response::LessonEvals { runs } => (render_lesson_runs(runs), true),
        Response::SkillConsolidation { consolidation } => {
            (render_consolidation(consolidation), true)
        }
        Response::Patches { repo, patches } => (render_patches(repo, patches), true),
        Response::MutantRuns { runs, fired } => (render_mutant_runs(runs, *fired), true),
        Response::MutantBranchOpened { id, url } => {
            (format!("mutant run {id} opened the PR {url}"), true)
        }
        Response::PatchOpened { id, pr, url } => {
            (format!("patch {id} is draft PR #{pr}: {url}"), true)
        }
        Response::Scripts {
            dir,
            drafts,
            scripts,
            runs,
            ..
        } => (render_scripts(dir, drafts, scripts, runs), true),
        Response::WorkspaceFile { path, bytes, text } => (
            text.clone()
                .unwrap_or_else(|| format!("{path}: {bytes} bytes, not text or too large to show")),
            true,
        ),
        // A listing of something that is off has nothing to list. That is
        // not a failure.
        Response::Off { message } => (message.clone(), true),
        Response::Error { message } => (format!("error: {message}"), false),
    }
}

/// Each cluster with its links, then the categories over their cap and the
/// skills with no record (ADR `skills-consolidate-before-accept`).
fn render_consolidation(found: &crate::protocol::SkillConsolidation) -> String {
    use std::fmt::Write as _;
    let mut out = format!(
        "consolidation {}: link at {}, merge at {} members, {} skills per category\n",
        if found.on { "on" } else { "off" },
        found.cluster_at,
        found.cluster_min,
        found.per_category
    );
    if found.clusters.is_empty() {
        out.push_str("no clusters\n");
    }
    for cluster in &found.clusters {
        let names: Vec<String> = cluster
            .members
            .iter()
            .map(|member| {
                if member.kept {
                    member.name.clone()
                } else {
                    format!("{} (draft)", member.name)
                }
            })
            .collect();
        let due = match cluster.merge {
            crate::protocol::MergeState::Short => "",
            crate::protocol::MergeState::Due => "  merge due",
            crate::protocol::MergeState::Waiting => "  merge drafted",
            crate::protocol::MergeState::Declined => "  kept apart",
        };
        let _ = writeln!(out, "cluster: {}{due}", names.join(", "));
        for link in &cluster.links {
            let _ = writeln!(out, "  {} ~ {}: {}", link.a, link.b, link.score);
        }
    }
    for ask in &found.asks {
        let state = ask.draft.map_or_else(
            || String::from("no draft"),
            |id| {
                let gain = if ask.failed { ", no gain" } else { "" };
                format!("draft {id}{gain}")
            },
        );
        let _ = writeln!(
            out,
            "ask {} across agents ({state}): {}",
            ask.id,
            ask.sources.join(", ")
        );
    }
    for merge in &found.merges {
        let _ = writeln!(
            out,
            "merge {} (draft {}, evals {}):",
            merge.name, merge.draft, merge.evals
        );
        for row in &merge.rows {
            let score =
                |value: Option<u32>| value.map_or_else(|| String::from("-"), |n| n.to_string());
            let _ = writeln!(
                out,
                "  {}: kept {}, merged {} (low {}) on {} cases{}",
                row.name,
                score(row.kept_mean),
                score(row.merged_mean),
                score(row.merged_low),
                row.cases,
                if row.regressed { ", fell" } else { "" }
            );
        }
    }
    for count in &found.over_cap {
        let _ = writeln!(
            out,
            "over the cap: {} has {} kept skills",
            count.category, count.kept
        );
    }
    if !found.unrecorded.is_empty() {
        let _ = writeln!(out, "no record yet: {}", found.unrecorded.join(", "));
    }
    out.trim_end().to_owned()
}

/// One line per skill, per file that does not load, and per draft.
/// With the gate, each skill says the model that it is validated on.
fn render_skills(
    skills: &[SkillEntry],
    invalid: &[InvalidSkill],
    drafts: &[SkillDraftEntry],
    gate: Option<&crate::protocol::EvalGate>,
) -> String {
    let mut lines: Vec<String> = skills
        .iter()
        .map(|skill| {
            let validated = gate.map_or_else(String::new, |gate| {
                let (note, _) = crate::protocol::SkillValidation::note(
                    skill.validated.as_ref(),
                    gate.model.as_deref(),
                );
                format!(" ({note})")
            });
            format!(
                "{}: {}{validated}{}",
                skill.name,
                skill.description,
                vet_words(skill.vet.as_ref())
            )
        })
        .collect();
    lines.extend(
        invalid
            .iter()
            .map(|file| format!("does not load: {} ({})", file.path, file.reason)),
    );
    lines.extend(drafts.iter().map(|draft| {
        let line = match draft.evals.as_ref().map(|run| run.state.as_str()) {
            Some(state @ ("queued" | "running")) => {
                format!("draft {}: {} is measured ({state})", draft.id, draft.name)
            }
            Some(state) => format!("draft {}: {} waits for you ({state})", draft.id, draft.name),
            None => format!("draft {}: {} waits for you", draft.id, draft.name),
        };
        format!("{line}{}", vet_words(draft.vet.as_ref()))
    }));
    if lines.is_empty() {
        lines.push(String::from("no skills yet"));
    }
    // The owner labels of the vet (ADR `a-skill-is-vetted-for-its-use`).
    lines.extend(
        gate.into_iter()
            .flat_map(|gate| &gate.vet_labels)
            .map(|labels| format!("vet {}", labels.words())),
    );
    lines.join("\n")
}

/// The line of the metaskill under the skills listing (ADR
/// `a-metaskill-writes-the-skill`).
fn metaskill_line(metaskill: &crate::protocol::MetaskillEntry) -> String {
    let source = if metaskill.shipped {
        "the starting text"
    } else if metaskill.problems.is_empty() {
        "edited"
    } else {
        "the file is refused, so the starting text counts"
    };
    let version: String = metaskill.digest.chars().take(12).collect();
    format!(
        "metaskill · {source} · version {version} · mode {}",
        metaskill.mode
    )
}

/// The answer to a command that changes the metaskill, as the CLI prints
/// it: `done` and the version line in place of the skills listing. A
/// failed sync still goes first, as in the listing. Any other answer, such
/// as a refusal, prints as [`render`] does.
#[must_use]
pub fn render_metaskill_done(response: &Response, done: &str) -> (String, bool) {
    let Response::Skills {
        metaskill,
        sync_failure,
        ..
    } = response
    else {
        return render(response);
    };
    let lines: Vec<String> = sync_failure
        .iter()
        .map(|failure| format!("error: {failure}"))
        .chain(std::iter::once(done.to_owned()))
        .chain(metaskill.iter().map(|metaskill| metaskill_line(metaskill)))
        .collect();
    (lines.join("\n"), true)
}

/// The metaskill, its version line first, and each problem of a refused
/// file last.
fn render_metaskill(metaskill: &crate::protocol::MetaskillEntry) -> String {
    use std::fmt::Write as _;
    let mut out = metaskill_line(metaskill);
    out.push_str("\n\n");
    out.push_str(metaskill.text.trim_end());
    for problem in &metaskill.problems {
        out.push_str("\nproblem: ");
        out.push_str(problem);
    }
    for skill in &metaskill.task_skills {
        let version: String = skill.metaskill.chars().take(12).collect();
        let _ = write!(
            out,
            "\n\ntask skill #{} · {} · {} · version {version} · {}\n{}",
            skill.id,
            skill.source,
            skill.outcome.as_deref().unwrap_or("no outcome"),
            skill.model,
            skill.text.trim_end()
        );
    }
    if let Some(found) = &metaskill.comparison {
        let _ = write!(out, "\n\nmodes compared #{} · {}", found.run, found.state);
        if let (Some(task), Some(shelf)) = (found.metaskill_mean, found.shelf_mean) {
            let _ = write!(out, " · {task} metaskill, {shelf} shelf, of 1000");
        }
        if let Some(note) = &found.note {
            let _ = write!(out, "\n{note}");
        }
        let mean = |value: Option<u32>| value.map_or_else(|| String::from("-"), |n| n.to_string());
        for case in &found.cases {
            let _ = write!(
                out,
                "\n  {} metaskill, {} shelf: {}",
                mean(case.metaskill_mean),
                mean(case.shelf_mean),
                case.task
            );
        }
    }
    if !metaskill.procedure_skills.is_empty() {
        let _ = write!(
            out,
            "\nprocedure skills, dropped in the metaskill arm: {}",
            metaskill.procedure_skills.join(", ")
        );
    }
    for edit in &metaskill.edits {
        let _ = write!(
            out,
            "\n\nedit #{} · {} · {} · evals {}",
            edit.id,
            edit.section,
            edit.status,
            edit.verdict.as_deref().unwrap_or("not run"),
        );
        if let (Some(with), Some(without)) = (edit.with_mean, edit.without_mean) {
            let _ = write!(out, " · {with} with, {without} without, of 1000");
        }
        if let Some(note) = &edit.note {
            let _ = write!(out, "\n{note}");
        }
        let _ = write!(
            out,
            "\nnull hypothesis: {}\n{}",
            edit.null_hypothesis,
            edit.body.trim_end()
        );
    }
    out
}

/// One line per eval run of a lesson draft, newest first: its number, its
/// state, its means and why it ran (ADR `lessons-prove-their-gain`).
fn render_lesson_runs(runs: &[crate::protocol::EvalRunEntry]) -> String {
    if runs.is_empty() {
        return String::from("no eval run of this lesson");
    }
    let mean = |value: Option<u32>| value.map_or_else(|| String::from("-"), |n| n.to_string());
    runs.iter()
        .map(|run| {
            let note = run
                .note
                .as_deref()
                .map(|note| format!(": {note}"))
                .unwrap_or_default();
            format!(
                "run {} {} {}, with {} without {} ({}){note}",
                run.id,
                run.name,
                run.state,
                mean(run.with_mean),
                mean(run.without_mean),
                run.reason
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each test case from a past message, under its skill, with its number for
/// a change or a drop (ADR `skill-cases-come-from-real-work`).
fn render_session_cases(cases: &[crate::protocol::SessionCaseEntry]) -> String {
    use littleguy_core::skill_gate::Check;
    use std::fmt::Write as _;
    if cases.is_empty() {
        return String::from("no test case comes from a past message yet");
    }
    let mut out = String::new();
    let mut last: Option<(&str, Option<i64>)> = None;
    for case in cases {
        let owner = (case.skill.as_str(), case.draft);
        if last != Some(owner) {
            let draft = case
                .draft
                .map(|id| format!(" (draft {id})"))
                .unwrap_or_default();
            let _ = writeln!(out, "{}{draft}", case.skill);
            last = Some(owner);
        }
        let _ = writeln!(
            out,
            "  {} {}, {}: {}",
            case.id,
            case.kind,
            case.side.replace('_', "-"),
            case.task
        );
        if let Some(quote) = &case.quote {
            let _ = writeln!(out, "    you said: {quote}");
        }
        for check in &case.checks {
            let _ = match check {
                Check::Contains(text) => writeln!(out, "    contains: {text}"),
                Check::Absent(text) => writeln!(out, "    absent: {text}"),
            };
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// The dry-run vet of each kept item, with each operation and the answer
/// of the model, so the owner can ask the two questions apart: does a
/// false flag come from a missing use, and does a found risk get
/// dismissed (ADR `a-skill-is-vetted-for-its-use`).
fn render_kept_vets(vets: &[crate::protocol::KeptVetEntry], unread: &[String]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for kept in vets {
        let _ = writeln!(
            out,
            "{} {}{}",
            kept.subject,
            kept.name,
            vet_words(Some(&kept.vet))
        );
        if let Some(note) = &kept.vet.note {
            let _ = writeln!(out, "  note: {note}");
        }
        for op in &kept.vet.ops {
            let why = if op.justification.is_empty() {
                "no justification"
            } else {
                op.justification.as_str()
            };
            let _ = writeln!(
                out,
                "  {}@{} {}{}: {:?}. {why}",
                op.kind,
                op.line,
                op.severity.as_deref().unwrap_or("no answer"),
                if op.flags { ", flags" } else { "" },
                op.matched,
            );
        }
    }
    for name in unread {
        let _ = writeln!(out, "script {name} · not vetted: its file does not read");
    }
    let flagged = vets
        .iter()
        .filter(|kept| kept.vet.verdict == "flag")
        .count();
    let _ = write!(
        out,
        "dry run: {} vetted, {flagged} flagged. No listing changes.",
        vets.len()
    );
    out
}

/// The words of a vet after a listing line (ADR
/// `a-skill-is-vetted-for-its-use`), or none before a vet ran.
fn vet_words(vet: Option<&crate::protocol::VetEntry>) -> String {
    match vet {
        Some(vet) if vet.flags.is_empty() => format!(" · vet {}", vet.verdict),
        Some(vet) => format!(" · vet {}: {}", vet.verdict, vet.flags.join(", ")),
        None => String::new(),
    }
}

/// One line per accepted script, per draft and per recent run.
fn render_scripts(
    dir: &str,
    drafts: &[ScriptDraftEntry],
    scripts: &[ScriptEntry],
    runs: &[ScriptRunEntry],
) -> String {
    let mut lines: Vec<String> = scripts
        .iter()
        .map(|script| {
            // An older daemon sends `drifted` without a fault.
            let drift = match (&script.fault, script.drifted) {
                (Some(fault), _) => format!(" (it does not run: {fault})"),
                (None, true) => String::from(" (it does not run)"),
                (None, false) => String::new(),
            };
            let usage = script.usage.as_ref().map_or_else(
                || String::from(" (no declared usage)"),
                |usage| {
                    format!(
                        " usage: {}",
                        code_text::text(&littleguy_core::script_usage::line(usage))
                    )
                },
            );
            let unnamed = if script.unnamed_exits.is_empty() {
                String::new()
            } else {
                let codes: Vec<String> = script
                    .unnamed_exits
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                format!(
                    " (runs returned undeclared exit codes {})",
                    codes.join(", ")
                )
            };
            format!(
                "{} [{}]: {}{drift}{usage}{unnamed}{}",
                code_text::text(&script.name),
                code_text::text(&script.runtime),
                code_text::text(&script.description),
                vet_words(script.vet.as_ref())
            )
        })
        .collect();
    lines.extend(drafts.iter().map(|draft| {
        let revises = if draft.revises {
            ", revises the script"
        } else {
            ""
        };
        format!(
            "draft {}: {} waits for you{revises}{}",
            draft.id,
            code_text::text(&draft.name),
            vet_words(draft.vet.as_ref())
        )
    }));
    if lines.is_empty() {
        lines.push(format!("no scripts in {dir} yet"));
    }
    if !runs.is_empty() {
        lines.push(String::from("recent runs:"));
        lines.extend(runs.iter().map(|run| {
            // An outcome can name a pattern that the model wrote (issue 342).
            let mut line = format!(
                "  {} {} {}",
                crate::stamp::from_millis(run.at_ms)
                    .map_or_else(String::new, crate::stamp::rfc3339),
                code_text::text(&run.name),
                littleguy_core::argv::text(&run.args)
            );
            if let Some(stdin) = &run.stdin {
                let _ = write!(line, " stdin {} chars", stdin.chars().count());
            }
            let _ = write!(line, ": {}", code_text::text(&run.outcome));
            if let Some(note) = run.runs_note() {
                let _ = write!(line, ", {note}");
            }
            line
        }));
    }
    lines.join("\n")
}

/// One draft whole, for `lg script show` and `lg script accept`: the
/// name, the runtime, the description and the code.
///
/// Each code point that does not show is a mark (issue 119). So no
/// carriage return or escape sequence reaches the terminal. A warning
/// counts the marks. The name and the runtime show marks too, because a
/// row in `memory.db` can skip the checks of `propose_script`.
#[must_use]
pub fn render_script_draft(draft: &ScriptDraftEntry) -> String {
    let revises = if draft.revises {
        "\nreplaces the accepted script of that name"
    } else {
        ""
    };
    let description = draft.description.trim();
    let usage = render_usage(draft.usage.as_ref());
    let fields = [
        draft.name.as_str(),
        &draft.runtime,
        description,
        &usage,
        &draft.code,
    ];
    let mut warning = code_text::warning(&fields)
        .map(|warning| format!("\nread with care: {warning}"))
        .unwrap_or_default();
    // Reserve <U+ for generated marks only when the preview needs them.
    let mixed = !warning.is_empty() && fields.iter().any(|field| field.contains("<U+"));
    if mixed {
        warning.push_str("\nIn this preview, <U+003C> means a literal < before U+.");
    }
    let preview = |value: &str| {
        if mixed && value.contains("<U+") {
            code_text::text(&value.replace("<U+", "<U+003C>U+"))
        } else {
            code_text::text(value)
        }
    };
    format!(
        "draft {}: {} [{}]{revises}{warning}\n{}\n{}\n\n{}",
        draft.id,
        preview(&draft.name),
        preview(&draft.runtime),
        preview(description),
        preview(&usage),
        preview(&draft.code)
    )
}

/// The interface that an accept enforces: each argument with its pattern,
/// and each exit code with its meaning. Two drafts with the same code and
/// another usage read apart.
fn render_usage(usage: Option<&littleguy_core::script_usage::Usage>) -> String {
    let Some(usage) = usage else {
        return String::from("usage: not declared, so run_script checks no argument");
    };
    let mut lines = vec![format!(
        "usage: {}",
        littleguy_core::script_usage::line(usage)
    )];
    for arg in &usage.args {
        let need = if arg.required { "required" } else { "optional" };
        lines.push(format!(
            "  {}: {need}, matches {}",
            arg.name.trim(),
            arg.pattern
        ));
    }
    for exit in &usage.exits {
        lines.push(format!("  exit {}: {}", exit.code, exit.meaning.trim()));
    }
    lines.join("\n")
}

/// The no-gain log: the count of no-gain runs, then one line per run and
/// one line per survivor.
fn render_mutant_runs(runs: &[crate::protocol::MutantRunEntry], fired: u32) -> String {
    if runs.is_empty() {
        return String::from("no mutant runs");
    }
    let mut lines = vec![format!("the gate found no gain {fired} times")];
    for run in runs {
        let head = run.head.get(..12).unwrap_or(&run.head);
        let verdict = run.verdict.as_deref().unwrap_or(&run.state);
        let mut line = format!(
            "run {}: {} {} at {head}, {verdict}",
            run.id, run.project, run.branch
        );
        if run.state == "done" && run.verdict.as_deref() != Some("unmeasured") {
            let _ = write!(
                line,
                ", {} counted, {} gained, {} lost, {} missed",
                run.counted, run.gained, run.lost, run.missed
            );
        }
        if !run.reason.is_empty() {
            let _ = write!(line, ", {}", run.reason);
        }
        if let Some(url) = &run.pr_url {
            let by = run.opened_by.as_deref().unwrap_or("agent");
            let _ = write!(line, ", opened by the {by}: {url}");
        }
        lines.push(line);
        for survivor in &run.survivors {
            lines.push(format!("  survives: {survivor}"));
        }
    }
    lines.join("\n")
}

/// One line per patch, with its status and PR.
fn render_patches(repo: &str, patches: &[PatchEntry]) -> String {
    if patches.is_empty() {
        return format!("no patches for {repo}");
    }
    patches
        .iter()
        .map(|patch| {
            let status = match (&patch.status[..], &patch.pr_url) {
                ("waiting", _) => String::from("waits for you"),
                (status, Some(url)) => format!("{status} {url}"),
                (status, None) => status.to_owned(),
            };
            let revises = patch
                .revises
                .map(|id| format!(" (revises patch {id})"))
                .unwrap_or_default();
            format!("patch {}: {}{revises}, {status}", patch.id, patch.title)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One patch whole, for `lg patch show` and `lg patch open`: the title,
/// the status, the warnings, the body and the diff.
#[must_use]
pub fn render_patch(patch: &PatchEntry) -> String {
    let mut text = format!(
        "patch {}: {}\nstatus: {}",
        patch.id, patch.title, patch.status
    );
    if let Some(url) = &patch.pr_url {
        let _ = write!(text, "\nPR: {url}");
    }
    if let Some(revised) = patch.revises {
        let _ = write!(text, "\nrevises patch {revised}");
    }
    let _ = write!(text, "\nbase: {}", patch.base);
    for warning in &patch.warnings {
        let _ = write!(text, "\nread with care: {warning}");
    }
    let _ = write!(text, "\n\n{}\n\n{}", patch.body.trim(), patch.diff);
    text
}

/// A time of the look-ahead list, in UTC to the minute.
fn ahead_time(at_ms: i64) -> String {
    jiff::Timestamp::from_millisecond(at_ms).map_or_else(
        |_| at_ms.to_string(),
        |at| at.strftime("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

/// One tally of the look-back list, for the owner: `heartbeat: 24 ran,
/// 20 with no model call, longest 3 min`.
fn tally_line(tally: &littleguy_core::lately::Tally) -> String {
    format!(
        "{}: {} ran, {} with no model call, longest {} min",
        tally.kind, tally.ran, tally.quiet, tally.longest_minutes
    )
}

/// The look-back list (ADR `the-owner-looks-back`): one tally for each
/// kind of tick, then one line for each tick, the newest first.
fn render_lately(
    now_ms: i64,
    hours: u32,
    partial: bool,
    tallies: &[littleguy_core::lately::Tally],
    ticks: &[littleguy_core::lately::Tick],
) -> String {
    use littleguy_core::lately::ago;

    if tallies.is_empty() {
        return format!("nothing ran on its own in the last {hours} h");
    }
    let mut lines: Vec<String> = tallies.iter().map(tally_line).collect();
    if partial {
        lines.push(String::from(
            "the tick log keeps its newest rows only, so older ticks of the window are gone",
        ));
    }
    for tick in ticks {
        lines.push(format!(
            "{}  {:<16} {}, {} min: {}",
            ahead_time(tick.seen_ms),
            ago(tick.seen_ms, now_ms),
            tick.kind,
            tick.minutes(),
            tick.outcome
        ));
    }
    lines.join("\n")
}

/// The diary (ADR `the-owner-reads-the-diary`): one line for each day,
/// today first, with a bar of up to ten blocks for its share of the
/// busiest day.
fn render_diary(zone: &str, partial: bool, days: &[littleguy_core::diary::Day]) -> String {
    let mut lines = vec![format!("days in {zone}, today first")];
    for day in days {
        let blocks = usize::try_from(day.bar.div_ceil(10)).unwrap_or(10);
        lines.push(format!(
            "{}  {:<10} {:>4} {:<5}  {:>11}  {}, {} with a model call",
            day.label,
            "#".repeat(blocks),
            day.calls,
            noun(day.calls, "call"),
            day.cost(),
            counted(day.ticks, "tick"),
            day.spent_ticks()
        ));
    }
    if partial {
        lines.push(String::from(
            "the tick log keeps its newest rows only, so older ticks are gone",
        ));
    }
    lines.join("\n")
}

/// `n` as the count of a noun.
fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The rhythm (ADR `the-owner-sees-when-they-write`): one row of 24
/// hours for each weekday, a mark for the turns of each hour, then the
/// advice on the quiet hours of the heartbeat.
fn render_rhythm(
    zone: &str,
    days: u32,
    partial: bool,
    rhythm: &littleguy_core::rhythm::Rhythm,
    heartbeat: Option<&littleguy_core::rhythm::Heartbeat>,
) -> String {
    use littleguy_core::rhythm::{WEEKDAY_NAMES, advice};

    /// The mark of each level, from no turn to the busiest hour.
    const MARKS: [char; 5] = ['.', '-', '+', '*', '#'];
    let mut lines = vec![
        format!(
            "{} of the web and the CLI in the last {}, by hour in {zone}",
            counted(rhythm.turns, "turn"),
            counted(days.into(), "day")
        ),
        String::from("     0         1         2"),
        String::from("     012345678901234567890123"),
    ];
    for (name, row) in WEEKDAY_NAMES.iter().zip(&rhythm.grid) {
        let marks: String = row
            .iter()
            .map(|&count| {
                let level = usize::try_from(rhythm.level(count)).unwrap_or(4);
                MARKS.get(level).copied().unwrap_or('#')
            })
            .collect();
        lines.push(format!("{name}  {marks}"));
    }
    if partial {
        lines.push(String::from(
            "the runtime keeps the runs of [runs] keep_days only, so older turns may be gone",
        ));
    }
    let advice = advice(rhythm, zone, heartbeat);
    lines.push(advice.text());
    if let Some(snippet) = advice.snippet() {
        lines.push(snippet);
    }
    lines.join("\n")
}

/// The reflexes for `lg reflexes`: what each one does, its switch and
/// whether its text changes anything.
fn render_reflexes(reflexes: &[crate::protocol::ReflexView]) -> String {
    if reflexes.is_empty() {
        return String::from(
            "No reflex yet. Add a [[reflex]] table to lg.toml, or a `reflexes` block to a skill.",
        );
    }
    let mut lines = Vec::new();
    for reflex in reflexes {
        let [shown, held] = reflex.lines();
        lines.push(format!(
            "{} [{}]: {}",
            reflex.name,
            reflex.switch.word(),
            reflex.state()
        ));
        lines.push(format!("  when {}, {}", reflex.when, reflex.then));
        lines.push(format!("  the aim: {}", reflex.expect));
        lines.push(format!("  {shown}"));
        lines.push(format!("  {held}"));
        lines.push(format!(
            "  {} characters added, {} tasks too new to count",
            reflex.chars, reflex.young
        ));
    }
    lines.join("\n")
}

/// The reversibility counters (ADR `write-reversibility-in-shadow`): the
/// mode, each demoted tool with its clear, the share of the calls that
/// `enforce` stops, then each cell and rule that stops one.
fn render_reversibility(
    mode: &str,
    counters: Option<&autumn_harvest_agent::reversibility::RevCounters>,
    demoted: &[crate::protocol::DemotedTool],
) -> String {
    use littleguy_core::reversibility::{OLD_COUNTS, PIVOT_LIMIT, Tally, cell_name};

    let mut lines = vec![format!("reversibility: {mode}")];
    lines.extend(demoted.iter().map(|entry| {
        format!(
            "`{tool}` broke its class {count} times, so no call of it can be undone. Trust it \
             again with `lg reversibility clear {tool}`",
            tool = entry.tool,
            count = entry.violations
        )
    }));
    let Some(counters) = counters else {
        lines.push(String::from(if mode == "off" {
            "no counters: set [reversibility] mode = \"shadow\" to count what enforce would do"
        } else {
            "no counters yet: they start with the next op"
        }));
        return lines.join("\n");
    };
    if mode == "off" {
        lines.push(String::from(OLD_COUNTS));
    }
    let tally = Tally::of(counters);
    lines.push(tally.headline());
    if tally.calls > 0 {
        lines.push(format!(
            "{} calls ran while a person watched, over {}",
            tally.attended,
            tally.ops()
        ));
    }
    for (cell, count) in &tally.would_ask {
        lines.push(format!("  ask         {:<24} {count}", cell_name(*cell)));
    }
    for (cell, count) in &tally.would_deny {
        lines.push(format!("  deny        {:<24} {count}", cell_name(*cell)));
    }
    if tally.pivot_asks > 0 {
        lines.push(format!("  pivot asks  {:<24} {}", "", tally.pivot_asks));
        if tally.over_counts_pivots() {
            lines.push(format!("    {PIVOT_LIMIT}"));
        }
    }
    if tally.other_rules > 0 {
        lines.push(format!("  other rules {:<24} {}", "", tally.other_rules));
    }
    if tally.units > 0 || tally.violations > 0 {
        lines.push(format!(
            "units {}, violations {}",
            tally.units, tally.violations
        ));
    }
    if !tally.unknown.is_empty() {
        let causes: Vec<String> = tally
            .unknown
            .iter()
            .map(|(cause, count)| format!("{cause} {count}"))
            .collect();
        lines.push(format!("unknown outcomes: {}", causes.join(", ")));
    }
    lines.join("\n")
}

/// The shelf (ADR `the-owner-sees-which-skills-earn-their-place`): one
/// line for each kept skill, the idle ones first, then the advice.
fn render_shelf(
    now_ms: i64,
    days: u32,
    partial: bool,
    catalog: bool,
    shelf: &littleguy_core::shelf::Shelf,
) -> String {
    use littleguy_core::lately::ago;

    if shelf.rows.is_empty() {
        return String::from("no kept skill");
    }
    let mut lines = vec![format!(
        "{}, the last {}: {} idle",
        counted(count(shelf.rows.len()), "kept skill"),
        counted(days.into(), "day"),
        shelf.idle
    )];
    if partial {
        lines.push(String::from(
            "the gate log keeps its newest rows only, so older loads of the window are gone",
        ));
    }
    for row in &shelf.rows {
        let last = row
            .last_ms
            .map_or_else(String::new, |last| format!(", last {}", ago(last, now_ms)));
        let named = if row.named > 0 {
            format!(", named {}", row.named)
        } else {
            String::new()
        };
        let listed = if row.listed { "  [in the prompt]" } else { "" };
        lines.push(format!(
            "{:<6} {:<24} loaded {}{named}{last}{listed}",
            row.standing.word(),
            row.name,
            row.loaded
        ));
    }
    if let Some(advice) = littleguy_core::shelf::advice(shelf, catalog) {
        lines.push(advice);
    }
    lines.join("\n")
}

/// The sources (ADR `the-owner-sees-what-the-assistant-reads`): the
/// verdict, one line for each host, the most pages first, then the thin
/// reasons.
fn render_sources(
    now_ms: i64,
    days: u32,
    partial: bool,
    sources: &littleguy_core::sources::Sources,
) -> String {
    use littleguy_core::lately::ago;

    let mut lines = vec![format!(
        "the last {}: {}. {}",
        counted(days.into(), "day"),
        sources.verdict.word(),
        littleguy_core::sources::advice(sources)
    )];
    if partial {
        lines.push(String::from(
            "the fetch log keeps its newest rows only, so older pages of the window are gone",
        ));
    }
    for host in &sources.hosts {
        let thin = if host.thin > 0 {
            format!(", {} thin", host.thin)
        } else {
            String::new()
        };
        let mostly = if host.mostly_thin {
            "  [mostly thin]"
        } else {
            ""
        };
        lines.push(format!(
            "{:<32} {}{thin}, last {}{mostly}",
            host.host,
            counted(host.pages, "page"),
            ago(host.last_ms, now_ms)
        ));
    }
    if sources.more_hosts > 0 {
        lines.push(format!("and {}", counted(sources.more_hosts, "more host")));
    }
    if !sources.reasons.is_empty() {
        let reasons: Vec<String> = sources
            .reasons
            .iter()
            .map(|(reason, n)| format!("{reason} {n}"))
            .collect();
        lines.push(format!("thin, by reason: {}", reasons.join(", ")));
    }
    lines.join("\n")
}

/// The brief wait (ADR `the-brief-meets-the-owner`): one line for each
/// morning, the newest first, then the advice on the time of the brief.
fn render_brief_wait(
    days: u32,
    partial: bool,
    brief: Option<&littleguy_core::brief_wait::Brief>,
    wait: &littleguy_core::brief_wait::BriefWait,
) -> String {
    use littleguy_core::brief_wait::{advice, clock, span};

    let mut lines = Vec::new();
    if let Some(brief) = brief {
        lines.push(format!(
            "the brief at \"{}\" in {}, the last {}: {}, \
             you wrote after it on {}, before it on {}, not at all on {}{}",
            brief.schedule,
            brief.zone,
            counted(days.into(), "day"),
            counted(count(wait.mornings.len()), "morning"),
            wait.after,
            wait.before,
            wait.silent,
            if wait.open.is_some() {
                ", not yet today"
            } else {
                ""
            }
        ));
        if let Some(median) = wait.median_wait {
            lines.push(format!("median wait {}", span(median)));
        }
        for morning in &wait.mornings {
            let first = morning.first.map_or_else(
                || String::from(wait.no_turn(morning)),
                |first| {
                    morning.waited().map_or_else(
                        || format!("first turn {}, before the brief", clock(first)),
                        |waited| format!("first turn {} (+{})", clock(first), span(waited)),
                    )
                },
            );
            let moved = if morning.moved {
                " (not the slot of today)"
            } else {
                ""
            };
            lines.push(format!(
                "{}  brief {}{moved}  {first}",
                morning.date,
                clock(morning.brief)
            ));
        }
    }
    if partial {
        lines.push(String::from(
            "old runs or old briefs are gone, so mornings of the window may miss turns or be missing",
        ));
    }
    let advice = advice(wait, brief);
    lines.push(advice.text());
    if let Some(snippet) = advice.snippet() {
        lines.push(snippet);
    }
    lines.join("\n")
}

/// `text` on one line, with a mark for each character that does not show.
/// The model writes the text of a wake, so a line feed or a tab also gets
/// a mark. Then the text cannot add a line to the list.
fn one_line(text: &str) -> String {
    code_text::text(text)
        .replace('\n', &code_text::mark('\n'))
        .replace('\t', &code_text::mark('\t'))
}

/// The look-ahead list (ADR `the-owner-looks-ahead`): the heartbeat
/// setting, then one line for each wake, the soonest first.
fn render_ahead(
    now_ms: i64,
    hours: u32,
    timer_ms: Option<i64>,
    heartbeat: Option<&crate::protocol::AheadBeat>,
    entries: &[littleguy_core::ahead::Entry],
) -> String {
    use std::fmt::Write as _;

    use littleguy_core::ahead::until;

    let mut lines = Vec::new();
    if let Some(beat) = heartbeat {
        let quiet = beat.quiet.as_ref().map_or_else(String::new, |quiet| {
            format!(", quiet {quiet} {}", beat.timezone)
        });
        lines.push(format!(
            "heartbeat: every {} min{quiet}",
            beat.every_minutes
        ));
    }
    if let Some(timer) = timer_ms {
        lines.push(format!(
            "engine timer: {} ({})",
            ahead_time(timer),
            until(timer, now_ms)
        ));
    }
    if entries.is_empty() {
        lines.push(format!("nothing wakes the assistant in the next {hours} h"));
    }
    for entry in entries {
        let mut line = format!(
            "{}  {:<14} {}",
            ahead_time(entry.at_ms),
            until(entry.at_ms, now_ms),
            entry.reason.label()
        );
        if let Some(id) = entry.id {
            let _ = write!(line, " {id}");
        }
        if !entry.about.is_empty() {
            let _ = write!(line, ": {}", one_line(&entry.about));
        }
        if let Some(forecast) = entry.forecast() {
            let _ = write!(line, " ({forecast})");
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// The threads that the spend names. It sums the rest in one line.
const SPEND_THREADS: usize = 10;

/// The sum of `rows`, under the name `model`.
fn sum_spend<'a>(model: String, rows: impl IntoIterator<Item = &'a ModelSpend>) -> ModelSpend {
    let mut sum = ModelSpend {
        model,
        calls: 0,
        input_tokens: 0,
        output_tokens: 0,
        cost_usd_micros: 0,
        unpriced_calls: 0,
    };
    for row in rows {
        sum.calls += row.calls;
        sum.input_tokens += row.input_tokens;
        sum.output_tokens += row.output_tokens;
        sum.cost_usd_micros += row.cost_usd_micros;
        sum.unpriced_calls += row.unpriced_calls;
    }
    sum
}

/// One row of the spend. A cost with unpriced calls is a floor, so it
/// carries a `+`.
fn spend_line(row: &ModelSpend) -> String {
    format!(
        "{}: {}, {} in, {} out, {}",
        row.model,
        counted(row.calls, "call"),
        row.input_tokens,
        row.output_tokens,
        littleguy_core::diary::dollars(row.cost_usd_micros, row.unpriced_calls > 0)
    )
}

/// One line for each chat (ADR `a-side-thread-shows-its-cost`): the main
/// chat with `total` less the threads, then each thread with the models that
/// it called. The lines add up to the total.
fn spend_by_chat(total: &ModelSpend, threads: &[ThreadSpend]) -> Vec<String> {
    use littleguy_core::thread_spend::rest;

    let all = sum_spend(String::new(), threads.iter().flat_map(|one| &one.models));
    let main = ModelSpend {
        model: String::from("main chat"),
        calls: rest(total.calls, all.calls),
        input_tokens: rest(total.input_tokens, all.input_tokens),
        output_tokens: rest(total.output_tokens, all.output_tokens),
        cost_usd_micros: rest(total.cost_usd_micros, all.cost_usd_micros),
        unpriced_calls: rest(total.unpriced_calls, all.unpriced_calls),
    };
    let (named, more) = threads.split_at(threads.len().min(SPEND_THREADS));
    let mut lines = vec![String::from("by chat:"), format!("  {}", spend_line(&main))];
    lines.extend(named.iter().map(|one| {
        let models: Vec<&str> = one.models.iter().map(|row| row.model.as_str()).collect();
        let name = format!(
            "{} {} [{}]",
            one.thread,
            one_line(&one.name),
            models.join(", ")
        );
        format!("  {}", spend_line(&sum_spend(name, &one.models)))
    }));
    if !more.is_empty() {
        let name = counted(more.len() as u64, "more thread");
        let rows = more.iter().flat_map(|one| &one.models);
        lines.push(format!("  {}", spend_line(&sum_spend(name, rows))));
    }
    lines
}

/// One line for each model, then the total, then one line for each chat when
/// a side thread ran. A `partial` window starts before the oldest call that
/// the ledger keeps, and a last line says so.
fn render_spend(models: &[ModelSpend], threads: &[ThreadSpend], partial: bool) -> String {
    let mut lines: Vec<String> = models.iter().map(spend_line).collect();
    if models.is_empty() {
        lines.push(String::from("no model calls in this window"));
    } else {
        let total = sum_spend(String::from("total"), models);
        let floor = total.unpriced_calls > 0;
        lines.push(format!(
            "total: {}",
            littleguy_core::diary::dollars(total.cost_usd_micros, floor)
        ));
        if !threads.is_empty() {
            lines.extend(spend_by_chat(&total, threads));
        }
    }
    if partial {
        lines.push(String::from(
            "the ledger keeps the runs of [runs] keep_days only, so older calls may be gone",
        ));
    }
    lines.join("\n")
}

/// The SQL profile as lines: the slowest statements by total time, each
/// with its runs and the flags of its plan (ADR sql-profiling).
fn render_sql(profile: &littleguy_stores::sql_profile::Snapshot) -> String {
    use littleguy_stores::sql_profile::millis;
    let mut lines = vec![format!(
        "{} statement(s), {} slow, slow at {}",
        profile.statements.len(),
        profile.slow_list.len(),
        millis(profile.slow)
    )];
    for stat in profile.statements.iter().take(10) {
        let flag = if stat.flags.is_clean() {
            String::new()
        } else {
            format!(" [scans {}]", stat.flags.scans.join(", "))
        };
        lines.push(format!(
            "{} {} runs, {} total, {} max: {}{flag}",
            stat.db,
            stat.runs,
            millis(stat.total),
            millis(stat.max),
            stat.sql
        ));
    }
    lines.join("\n")
}

fn render_plans(goals: &[GoalEntry], ideas: &[IdeaEntry], answered: &[IdeaEntry]) -> String {
    let mut lines = Vec::new();
    for goal in goals {
        lines.push(format!(
            "goal {} ({}): {}",
            goal.id, goal.status, goal.title
        ));
    }
    for idea in ideas {
        lines.push(format!("idea {}: {}", idea.id, idea.title));
    }
    for idea in answered {
        lines.push(format!("idea {} (answered): {}", idea.id, idea.title));
    }
    if lines.is_empty() {
        return String::from("no goals and no ideas yet");
    }
    lines.join("\n")
}

/// One line per file: its size and its path.
fn render_workspace(files: &[WorkspaceEntry]) -> String {
    if files.is_empty() {
        return String::from("the workspace is empty");
    }
    files
        .iter()
        .map(|file| format!("{:>9}  {}", file.bytes, file.path))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The chat thread, then each kept news turn that left the window.
fn render_thread(turns: &[Turn], earlier: &[crate::protocol::KeptNews]) -> String {
    if earlier.is_empty() {
        return render_history(turns);
    }
    turns
        .iter()
        .map(|turn| render_history(std::slice::from_ref(turn)))
        .chain(
            earlier
                .iter()
                .map(|row| format!("littleguy (on its own, earlier): {}", row.text)),
        )
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What waits on each tab of the workspace page, on one line.
fn render_tab_counts(
    goals: u32,
    skills: u32,
    patches: Option<u32>,
    scripts: Option<u32>,
) -> String {
    let mut parts = vec![format!("{goals} goals"), format!("{skills} skill drafts")];
    parts.extend(patches.map(|n| format!("{n} patches")));
    parts.extend(scripts.map(|n| format!("{n} script drafts")));
    format!("waiting for you: {}", parts.join(", "))
}

/// One block per turn, oldest first.
fn render_history(turns: &[Turn]) -> String {
    if turns.is_empty() {
        return String::from("no conversation yet");
    }
    turns
        .iter()
        .map(|turn| {
            let who = match turn.from {
                Speaker::Person => "you",
                Speaker::Assistant => "littleguy",
                Speaker::Unprompted => "littleguy (on its own)",
            };
            format!("{who}: {}", turn.text)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The past conversations, one line each, under the owner and the
/// retention window. The owner line shows why a history is empty after a
/// start under another `$USER` (issue #424).
fn render_conversations(
    entries: &[ConversationEntry],
    keep_days: u32,
    partial: bool,
    owner: Option<&str>,
) -> String {
    let mut lines: Vec<String> = owner
        .map(|owner| format!("owner: {owner}"))
        .into_iter()
        .collect();
    lines.push(keep_line(keep_days));
    if entries.is_empty() {
        lines.push(String::from("no conversation yet"));
    }
    let oldest = entries.last().map(|entry| entry.id);
    for entry in entries {
        let title: String = entry
            .first_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let title: String = title.chars().take(80).collect();
        let mut line = format!("#{} {} turns: {title}", entry.id, entry.turns);
        if entry.live {
            line.push_str(" (now)");
        }
        if partial && Some(entry.id) == oldest {
            line.push_str(" (began earlier; its first turns are gone)");
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// The pairs that mark a hit in a line of `lg history --find`, in order.
const MARKS: [(char, char); 3] = [('[', ']'), ('⟦', '⟧'), ('«', '»')];

/// The turns that hold a phrase, one line each, the newest first (ADR
/// `the-owner-finds-a-past-conversation`). Each line names its
/// conversation, so `lg history <id>` opens it, and marks the hit.
fn render_found(phrase: &str, hits: &[littleguy_core::find::Hit], more: bool) -> String {
    if hits.is_empty() {
        return format!("no turn that you wrote holds \"{phrase}\"");
    }
    let mut lines: Vec<String> = hits
        .iter()
        .map(|hit| {
            let snippet = &hit.snippet;
            let (open, close) = marks(snippet);
            format!(
                "{}  #{}{}  {}{}{open}{}{close}{}{}",
                ahead_time(hit.at_ms),
                hit.conversation,
                if hit.live { " (now)" } else { "" },
                if snippet.cut_before { "…" } else { "" },
                snippet.before,
                snippet.hit,
                snippet.after,
                if snippet.cut_after { "…" } else { "" },
            )
        })
        .collect();
    if more {
        lines.push(format!(
            "older turns hold it too; the newest {} show",
            hits.len()
        ));
    }
    lines.join("\n")
}

/// The first pair of [`MARKS`] that `snippet` does not hold, so the mark
/// is clear. The first pair when the snippet holds a character of each
/// pair.
fn marks(snippet: &littleguy_core::find::Snippet) -> (char, char) {
    let held = |c: char| {
        [&snippet.before, &snippet.hit, &snippet.after]
            .iter()
            .any(|part| part.contains(c))
    };
    MARKS
        .into_iter()
        .find(|(open, close)| !held(*open) && !held(*close))
        .unwrap_or(MARKS[0])
}

/// The sentence that says how long a past conversation stays.
#[must_use]
pub fn keep_line(keep_days: u32) -> String {
    match keep_days {
        0 => String::from(
            "littleguy keeps no past conversations: [runs] keep_days is 0. Older ones are gone.",
        ),
        1 => String::from(
            "littleguy keeps past conversations for 1 day ([runs] keep_days). Older ones are gone.",
        ),
        days => format!(
            "littleguy keeps past conversations for {days} days ([runs] keep_days). Older ones are gone."
        ),
    }
}

/// The turns of a past conversation, with each tool call on its own line.
fn render_past(turns: &[PastTurn]) -> String {
    turns
        .iter()
        .map(|turn| {
            let who = match turn.from {
                Speaker::Person => "you",
                Speaker::Assistant | Speaker::Unprompted => "littleguy",
            };
            let mut text = format!("{who}: {}", turn.text);
            for call in &turn.calls {
                let _ = std::fmt::Write::write_fmt(
                    &mut text,
                    format_args!("\n  (called {})", call.tool),
                );
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The sections a reload applied, the sections that an op in a wait does
/// not see yet, the sections that wait for a start, and what to write for
/// each retired key.
fn render_reload(
    applied: &[String],
    restart: &[String],
    notes: &[String],
    held: Option<&HeldSections>,
) -> String {
    let mut lines = vec![if applied.is_empty() {
        String::from("the config changed nothing that runs")
    } else {
        format!("applied: {}", applied.join(", "))
    }];
    if let Some(held) = held {
        lines.push(format!(
            "from the next message: {}. Request #{} waits for you, and its \
             message finishes with the old values",
            held.sections.join(", "),
            held.approval
        ));
    }
    if !restart.is_empty() {
        lines.push(format!(
            "at the next start of `lg serve`: {}",
            restart.join(", ")
        ));
    }
    lines.extend(notes.iter().map(|note| format!("note: {note}")));
    lines.join("\n")
}

/// Each correction that comes back, with the words that give it.
fn render_repeats(read: usize, repeats: &[littleguy_core::coach::repeats::Repeat]) -> String {
    if repeats.is_empty() {
        return format!("no correction comes back in {read} messages");
    }
    let mut lines = Vec::new();
    for repeat in repeats {
        lines.push(format!("{} ({} messages)", repeat.line, repeat.said.len()));
        lines.extend(
            repeat
                .said
                .iter()
                .map(|said| format!("  \"{}\"", said.quote)),
        );
    }
    lines.join("\n")
}

/// One line per overlay version, oldest first, and the active one.
fn render_overlays(active: Option<u64>, entries: &[OverlayEntry]) -> String {
    if entries.is_empty() {
        return String::from("no overlay versions. Run `lg refine propose`");
    }
    let mut lines: Vec<String> = entries.iter().map(render_overlay_line).collect();
    if active.is_none() {
        lines.push(String::from(
            "no version is active: the assistant runs on its config",
        ));
    }
    lines.join("\n")
}

/// One overlay version: a mark for the active one, the version, the
/// author, the date and the parts that it sets.
fn render_overlay_line(entry: &OverlayEntry) -> String {
    let mark = if entry.active { "*" } else { " " };
    let parts = if entry.parts.is_empty() {
        String::from("(no change)")
    } else {
        entry.parts.join(", ")
    };
    format!(
        "{mark} v{}\t{}\t{}\t{parts}",
        entry.version, entry.author, entry.created_at
    )
}

/// What the owner does about request `approval`, which waits for a
/// connect. It never names `lg approve`: an approval with no connection
/// only makes the call ask again, and a call asks a few times at most.
/// `shows` names the command that shows the answer.
fn connect_steps(approval: i64, need: &ConnectNeed, shows: &str) -> String {
    format!(
        "Run `{}`, and the call goes on by itself. {shows} then shows the answer. \
         To go on without the account, run `lg deny {approval}`",
        need.command()
    )
}

/// What shows the answer to a chat whose client does not know the
/// conversation: `lg history` reads the main chat only.
const SHOWS_THE_ANSWER: &str = "`lg history` (or `lg threads show <number>` for a side thread)";

/// Each call that waits, with what it does. A call that waits for a
/// connect says how to connect.
/// The side threads as `lg threads` prints them, one a line.
fn render_subthreads(entries: &[SubthreadEntry]) -> String {
    if entries.is_empty() {
        return String::from("no side threads. lg threads new opens one");
    }
    entries
        .iter()
        .map(subthread_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each message that got no answer, with the reason.
fn render_unanswered(entries: &[UnansweredMessage]) -> String {
    if entries.is_empty() {
        return String::from("each message got its answer");
    }
    entries
        .iter()
        .map(|entry| format!("{}\n   no answer: {}", entry.text, entry.error))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The threads that got their `messages` messages again.
fn render_resent(messages: u64, threads: &[SubthreadEntry]) -> String {
    if messages == 0 {
        // A turn can end early, and an archived thread can keep a message.
        return String::from("no open thread has a message to send again");
    }
    let noun = if messages == 1 { "message" } else { "messages" };
    format!("sent {messages} {noun} again:\n{}", names(threads))
}

/// The number and the name of each of `threads`, one a line.
fn names(threads: &[SubthreadEntry]) -> String {
    threads
        .iter()
        .map(|entry| format!("{} {}", entry.id, plain(&entry.name())))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The threads that go on with the work that stopped early.
fn render_going_on(threads: &[SubthreadEntry]) -> String {
    if threads.is_empty() {
        return String::from("no thread stopped early with work that can go on");
    }
    format!("goes on:\n{}", names(threads))
}

/// `lg threads show` adds live status to history. Only refresh an empty history.
pub async fn render_for(socket: &Path, request: &Request, response: &Response) -> (String, bool) {
    let (Request::InSubthread { thread, .. }, Response::History { turns }) = (request, response)
    else {
        return render(response);
    };
    let check = async {
        let status = Request::SubthreadShow { thread: *thread };
        let phase = send_within(socket, &status, Duration::ZERO).await?;
        let Response::Subthread { entry } = phase else {
            return Ok::<_, anyhow::Error>(render(&phase));
        };
        if !turns.is_empty() {
            return Ok((render_thread_history(&entry, turns), true));
        }
        if let Some(note) = first_turn(&entry) {
            return Ok((note, true));
        }
        // The turn may have finished between history and the phase check.
        let refreshed = send_within(socket, request, Duration::ZERO).await?;
        Ok(match &refreshed {
            Response::History { turns } => (render_thread_history(&entry, turns), true),
            _ => render(&refreshed),
        })
    };
    match tokio::time::timeout(Duration::from_secs(5), check).await {
        Ok(Ok(output)) => output,
        _ if !turns.is_empty() => render(response),
        Ok(Err(error)) => (format!("error: cannot check thread status: {error}"), false),
        Err(_) => (
            String::from("error: timed out checking thread status"),
            false,
        ),
    }
}

/// History only holds finished turns. Show what keeps the first one open.
fn first_turn(entry: &SubthreadEntry) -> Option<String> {
    use crate::protocol::SubthreadPhase;

    match entry.phase {
        SubthreadPhase::Working => Some(subthread_line(entry)),
        SubthreadPhase::Waiting => Some(format!("{}\nSee `lg approvals`.", subthread_line(entry))),
        SubthreadPhase::Idle | SubthreadPhase::Archived => None,
    }
}

/// A failed first turn leaves no history. Its status still says what happened.
fn render_thread_history(entry: &SubthreadEntry, turns: &[Turn]) -> String {
    let header = subthread_line(entry);
    if turns.is_empty() && entry.last_turn_failed {
        return if entry.phase == crate::protocol::SubthreadPhase::Idle {
            header
        } else {
            format!("{header}\n\nlast turn failed")
        };
    }
    format!("{header}\n\n{}", render_history(turns))
}

/// `text` in one line, with no control byte for the terminal.
fn plain(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// One side thread as a line: its number, where it stands, and its name.
fn subthread_line(entry: &SubthreadEntry) -> String {
    use crate::protocol::SubthreadPhase;

    let opener = match entry.opener {
        SubthreadOpener::Owner => "",
        SubthreadOpener::Assistant => " (opened by the assistant)",
    };
    let doing = entry.step.as_ref().map_or_else(String::new, |step| {
        format!(
            "\n   {}",
            plain(&step.line(jiff::Timestamp::now().as_millisecond()))
        )
    });
    let model = entry
        .model
        .as_ref()
        .map_or_else(String::new, |model| format!(" [{}]", plain(&model.line())));
    let early = entry.early_stop.as_ref().map_or_else(String::new, |stop| {
        let on = if stop.goes_on && entry.phase == SubthreadPhase::Idle {
            format!(". `lg threads go-on {}` goes on", entry.id.get())
        } else {
            String::new()
        };
        format!("\n   {}{on}", plain(&stop.reason))
    });
    let lost = match entry.unanswered {
        0 => String::new(),
        1 => String::from("\n   1 message got no answer"),
        more => format!("\n   {more} messages got no answer"),
    };
    format!(
        "{} {}: {}{opener}{model}{doing}{early}{lost}",
        entry.id,
        if entry.last_turn_failed && entry.phase == SubthreadPhase::Idle {
            "idle (last turn failed)"
        } else if entry.early_stop.is_some() && entry.phase == SubthreadPhase::Idle {
            "idle (stopped early)"
        } else {
            entry.phase.label()
        },
        plain(&entry.name())
    )
}

fn render_approvals(entries: &[ApprovalEntry]) -> String {
    if entries.is_empty() {
        return String::from("no calls wait for an approval or a connect");
    }
    entries
        .iter()
        .map(|e| {
            let asker = e.subthread.as_ref().map_or_else(String::new, |thread| {
                format!("\nAsked in side thread {}: {}", thread.id, thread.name)
            });
            let shows = e.subthread.as_ref().map_or_else(
                || String::from("`lg history`"),
                |thread| format!("`lg threads show {}`", thread.id.get()),
            );
            let text = e.connect.as_ref().map_or_else(
                || format!("#{} {}\n{}", e.id, e.tool, e.text),
                |need| {
                    format!(
                        "#{} {} (waits for a connect)\n{}\n{}",
                        e.id,
                        e.tool,
                        e.text,
                        connect_steps(e.id, need, &shows)
                    )
                },
            );
            let text = format!("{text}{asker}");
            match crate::approvals::Extras::of(e).text(e.id, usize::MAX) {
                Some(more) => format!("{text}\n{more}"),
                None => text,
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One line per connection: integration, connection id, provider, date and
/// whether it needs a new connect.
fn render_connections(entries: &[ConnectionEntry]) -> String {
    if entries.is_empty() {
        return String::from("no connections. Run `lg connect <integration>`");
    }
    entries
        .iter()
        .map(|e| {
            let state = if e.refresh_exhausted {
                "connect again"
            } else {
                "ok"
            };
            format!(
                "{}\t{}\t{}\t{}\t{state}",
                e.integration, e.connection, e.provider, e.created_at
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One line per allowed sender: channel, sender and source.
fn render_pairs(entries: &[PairEntry]) -> String {
    if entries.is_empty() {
        return String::from("no allowed senders");
    }
    entries
        .iter()
        .map(|e| format!("{}\t{}\t{}", e.channel, e.sender, e.source))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_reflexes_show_their_switch_and_their_numbers() {
        use littleguy_core::reflex_verdict::{Arms, Switch, Verdict};

        let text = render_reflexes(&[crate::protocol::ReflexView {
            name: String::from("index"),
            when: String::from("it searches"),
            then: String::from("the index answers"),
            expect: String::from("no second search"),
            switch: Switch::On,
            verdict: Verdict::Works,
            arms: Arms {
                shown: 60,
                shown_did: 45,
                held: 20,
                held_did: 8,
            },
            young: 2,
            chars: 900,
        }]);
        assert!(
            text.starts_with("index [measured]: On. It works."),
            "{text}"
        );
        assert!(text.contains("With the text: 45 of 60 tasks (75%)"));
        assert!(text.contains("Held back: 8 of 20 tasks (40%)"));
        assert_eq!(
            render_reflexes(&[]),
            "No reflex yet. Add a [[reflex]] table to lg.toml, or a `reflexes` block to a skill."
        );
    }

    fn working_thread() -> SubthreadEntry {
        super::SubthreadEntry {
            last_turn_failed: false,
            queued: 0,
            unanswered: 0,
            early_stop: None,
            id: littleguy_core::SubthreadId::new(3).unwrap(),
            title: Some(String::from("Docs")),
            phase: crate::protocol::SubthreadPhase::Working,
            opener: super::SubthreadOpener::Owner,
            project: None,
            model: None,
            created_ms: 0,
            active_ms: 0,
            step: None,
        }
    }

    #[tokio::test]
    async fn show_keeps_nonempty_history_if_status_is_unavailable() {
        let request = crate::threads_command::beside(Some(working_thread().id), Request::History);
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("missing.sock");
        let history = Response::History {
            turns: vec![crate::protocol::Turn {
                from: crate::protocol::Speaker::Person,
                text: String::from("hello"),
            }],
        };
        assert_eq!(
            render_for(&socket, &request, &history).await,
            render(&history)
        );
        let (text, ok) = render_for(&socket, &request, &Response::History { turns: vec![] }).await;
        assert!(!ok, "{text}");
        assert!(text.contains("thread status"), "{text}");
    }

    async fn show_history(
        entry: SubthreadEntry,
        turns: Vec<Turn>,
        completed: Option<Response>,
    ) -> (String, bool) {
        let thread = entry.id;
        let request = crate::threads_command::beside(Some(thread), Request::History);
        let history = Response::History { turns };
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let listener = local::bind(&socket).unwrap();
        let daemon = async {
            let status = Request::SubthreadShow { thread };
            let mut replies = vec![(&status, Response::Subthread { entry })];
            if let Some(turns) = completed {
                replies.push((&request, turns));
            }
            for (expected, response) in replies {
                let (read, mut write) = local::accept(&listener).await.unwrap().into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                assert_eq!(&serde_json::from_str::<Request>(&line).unwrap(), expected);
                let mut answer = serde_json::to_vec(&response).unwrap();
                answer.push(b'\n');
                write.write_all(&answer).await.unwrap();
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(render_for(&socket, &request, &history), daemon)
        })
        .await
        .unwrap();
        result
    }

    #[tokio::test]
    async fn show_adds_status_without_refetching_nonempty_history() {
        let turn = Turn {
            from: Speaker::Person,
            text: String::from("hello"),
        };
        let (text, ok) = show_history(working_thread(), vec![turn], None).await;
        assert!(ok);
        assert_eq!(text, "#3 working: Docs\n\nyou: hello");
    }

    #[tokio::test]
    async fn show_checks_the_thread_when_its_first_turn_waits_for_approval() {
        let mut entry = working_thread();
        entry.phase = crate::protocol::SubthreadPhase::Waiting;
        let (text, ok) = show_history(entry, vec![], None).await;
        assert!(ok);
        assert_eq!(text, "#3 waiting for you: Docs\nSee `lg approvals`.");
    }

    #[tokio::test]
    async fn show_refreshes_history_when_the_first_turn_just_finished() {
        let mut entry = working_thread();
        entry.phase = crate::protocol::SubthreadPhase::Idle;
        let history = Response::History {
            turns: vec![crate::protocol::Turn {
                from: crate::protocol::Speaker::Person,
                text: String::from("just finished"),
            }],
        };
        let expected = (String::from("#3 idle: Docs\n\nyou: just finished"), true);
        assert_eq!(show_history(entry, vec![], Some(history)).await, expected);
    }

    #[tokio::test]
    async fn show_reports_a_failed_first_turn_without_history() {
        let mut entry = working_thread();
        entry.phase = crate::protocol::SubthreadPhase::Idle;
        entry.last_turn_failed = true;
        let history = Response::History { turns: vec![] };
        let (text, ok) = show_history(entry, vec![], Some(history)).await;
        assert!(ok);
        assert_eq!(text, "#3 idle (last turn failed): Docs");
    }

    #[tokio::test(start_paused = true)]
    async fn show_bounds_the_wait_for_a_silent_daemon() {
        for stall_on_refresh in [false, true] {
            check_thread_deadline(stall_on_refresh).await;
        }
    }

    async fn check_thread_deadline(stall_on_refresh: bool) {
        let mut entry = working_thread();
        entry.phase = crate::protocol::SubthreadPhase::Idle;
        let request = crate::threads_command::beside(Some(entry.id), Request::History);
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let listener = local::bind(&socket).unwrap();
        let history = Response::History { turns: vec![] };
        let ((text, ok), _stream) = tokio::time::timeout(Duration::from_secs(6), async {
            tokio::join!(render_for(&socket, &request, &history), async {
                if stall_on_refresh {
                    let (read, mut write) = local::accept(&listener).await.unwrap().into_split();
                    let mut line = String::new();
                    BufReader::new(read).read_line(&mut line).await.unwrap();
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let mut answer = serde_json::to_vec(&Response::Subthread { entry }).unwrap();
                    answer.push(b'\n');
                    write.write_all(&answer).await.unwrap();
                }
                local::accept(&listener).await.unwrap()
            })
        })
        .await
        .unwrap();
        assert!(!ok, "{text}");
        assert!(text.contains("timed out checking thread status"), "{text}");
    }

    #[test]
    fn a_thread_line_says_what_the_thread_does_now() {
        let mut entry = working_thread();
        assert_eq!(super::subthread_line(&entry), "#3 working: Docs");
        assert!(first_turn(&entry).unwrap().contains("working"));
        entry.step = Some(crate::protocol::SubthreadStep {
            number: 1,
            about: String::from("Running cargo test"),
            since_ms: jiff::Timestamp::now().as_millisecond() - 245_000,
        });
        assert_eq!(
            super::subthread_line(&entry),
            "#3 working: Docs\n   Running cargo test (4m)"
        );
        entry.step = None;
        entry.phase = crate::protocol::SubthreadPhase::Idle;
        assert_eq!(first_turn(&entry), None);
        entry.last_turn_failed = true;
        assert_eq!(
            super::subthread_line(&entry),
            "#3 idle (last turn failed): Docs"
        );
        entry.unanswered = 2;
        assert_eq!(
            super::subthread_line(&entry),
            "#3 idle (last turn failed): Docs\n   2 messages got no answer"
        );
        let sent = super::render_resent(1, std::slice::from_ref(&entry));
        assert_eq!(sent, "sent 1 message again:\n#3 Docs");
        assert!(super::render_resent(0, &[]).contains("no open thread"));
        entry.unanswered = 0;
        entry.last_turn_failed = false;
        let stop = |goes_on| {
            Some(littleguy_core::early_stop::EarlyStop {
                reason: String::from("No round left"),
                goes_on,
            })
        };
        entry.early_stop = stop(true);
        assert_eq!(
            super::subthread_line(&entry),
            "#3 idle (stopped early): Docs\n   No round left. `lg threads go-on 3` goes on"
        );
        let on = super::render_going_on(std::slice::from_ref(&entry));
        assert_eq!(on, "goes on:\n#3 Docs");
        assert!(super::render_going_on(&[]).contains("no thread stopped early"));
        entry.early_stop = stop(false);
        assert_eq!(
            super::subthread_line(&entry),
            "#3 idle (stopped early): Docs\n   No round left"
        );
        entry.early_stop = None;
        entry.last_turn_failed = true;
        entry.phase = crate::protocol::SubthreadPhase::Working;
        entry.model = Some(littleguy_core::thread_model::ThreadModel {
            provider: Some(littleguy_core::ModelProvider::Claude),
            name: Some(String::from("claude-opus-5-5")),
            reasoning: None,
        });
        assert_eq!(
            super::subthread_line(&entry),
            "#3 working: Docs [claude claude-opus-5-5]"
        );
        entry.phase = crate::protocol::SubthreadPhase::Idle;
        assert_eq!(
            render_thread_history(&entry, &[]),
            "#3 idle (last turn failed): Docs [claude claude-opus-5-5]"
        );
        entry.last_turn_failed = false;
        assert_eq!(
            render_thread_history(&entry, &[]),
            "#3 idle: Docs [claude claude-opus-5-5]\n\nno conversation yet"
        );
        let turn = Turn {
            from: Speaker::Person,
            text: String::from("hello"),
        };
        entry.last_turn_failed = true;
        assert_eq!(
            render_thread_history(&entry, &[turn]),
            "#3 idle (last turn failed): Docs [claude claude-opus-5-5]\n\nyou: hello"
        );
        entry.phase = crate::protocol::SubthreadPhase::Archived;
        entry.title = Some(String::from("Doc\ns\x1b!"));
        assert_eq!(
            render_thread_history(&entry, &[]),
            "#3 archived: Doc s ! [claude claude-opus-5-5]\n\nlast turn failed"
        );
    }

    use super::*;
    use crate::protocol::{ScriptFault, chat_of};

    #[test]
    fn the_tab_counts_leave_out_a_tab_that_is_off() {
        let counts = |patches, scripts| Response::TabCounts {
            goals: 2,
            skills: 0,
            patches,
            scripts,
        };
        assert_eq!(
            render(&counts(None, None)),
            (
                String::from("waiting for you: 2 goals, 0 skill drafts"),
                true
            )
        );
        assert_eq!(
            render(&counts(Some(0), Some(3))).0,
            "waiting for you: 2 goals, 0 skill drafts, 0 patches, 3 script drafts"
        );
    }

    /// Issue 545: the owner reads each open ask for a merge across agents.
    #[test]
    fn the_consolidation_lists_each_open_ask() {
        let ask = |id, draft| crate::protocol::OpenMergeAsk {
            id,
            digest: String::from("d"),
            sources: vec![String::from("ana/mail"), String::from("bo/post")],
            draft,
            failed: draft.is_some(),
        };
        let text = render_consolidation(&crate::protocol::SkillConsolidation {
            asks: vec![ask(1, None), ask(2, Some(9))],
            ..Default::default()
        });
        assert!(
            text.contains("ask 1 across agents (no draft): ana/mail, bo/post"),
            "{text}"
        );
        assert!(
            text.contains("ask 2 across agents (draft 9, no gain)"),
            "{text}"
        );
    }

    /// autumn-harvest issue #3163: a failed skill sync leads the listing.
    #[test]
    fn a_failed_skill_sync_leads_the_skills_listing() {
        let listing = |sync_failure: Option<String>| Response::Skills {
            skills: Vec::new(),
            invalid: Vec::new(),
            drafts: Vec::new(),
            gate: None,
            eval_runs: Vec::new(),
            kept_evals: Vec::new(),
            consolidation: None,
            chains: Vec::new(),
            metaskill: None,
            sync_failure,
        };
        let (text, _) = render(&listing(Some(
            "the skills did not reach the assistant: x".into(),
        )));
        assert!(
            text.starts_with("error: the skills did not reach the assistant: x"),
            "{text}"
        );
        let (text, _) = render(&listing(None));
        assert!(!text.contains("error:"), "{text}");
    }

    #[test]
    fn the_cases_from_past_messages_render_under_their_skill() {
        use littleguy_core::skill_gate::Check;
        let case = |id, skill: &str, draft| crate::protocol::SessionCaseEntry {
            id: littleguy_core::SessionCaseId::new(id),
            skill: skill.to_owned(),
            draft,
            kind: String::from("correction"),
            side: String::from("held_out"),
            task: String::from("Write the note."),
            checks: vec![
                Check::Contains(String::from("what changed")),
                Check::Absent(String::from("exciting")),
            ],
            quote: (id == 1).then(|| String::from("too long")),
            created_ms: 1,
        };
        let (text, ok) = render(&Response::SessionCases {
            cases: vec![
                case(1, "note", None),
                case(2, "note", None),
                case(3, "note", Some(9)),
            ],
        });
        assert!(ok);
        let checks = "    contains: what changed\n    absent: exciting";
        assert_eq!(
            text,
            format!(
                "note\n  #1 correction, held-out: Write the note.\n    you said: too long\n{checks}\n  \
                 #2 correction, held-out: Write the note.\n{checks}\nnote (draft 9)\n  \
                 #3 correction, held-out: Write the note.\n{checks}"
            )
        );
        let (none, _) = render(&Response::SessionCases { cases: Vec::new() });
        assert!(none.contains("no test case"), "{none}");
    }

    #[test]
    fn the_runs_of_a_lesson_render_one_per_line() {
        let run = |id, state: &str, with_mean, note: Option<&str>| crate::protocol::EvalRunEntry {
            id,
            subject: String::from("lesson"),
            draft: None,
            name: String::from("lesson:l"),
            reason: String::from("draft 3"),
            state: state.to_owned(),
            trials: 5,
            margin: 200,
            with_mean,
            without_mean: with_mean.map(|_| 500),
            note: note.map(str::to_owned),
            created_ms: 1,
            finished_ms: None,
            evals: Vec::new(),
            draft_status: None,
            keeps_apart_as: None,
            session_evals: Vec::new(),
            evidence: None,
            cases: Vec::new(),
        };
        let (text, ok) = render(&Response::LessonEvals {
            runs: vec![
                run(2, "gain", Some(900), None),
                run(1, "superseded", None, Some("waits for the daily trial cap")),
            ],
        });
        assert!(ok);
        assert_eq!(
            text,
            "run 2 lesson:l gain, with 900 without 500 (draft 3)\n\
             run 1 lesson:l superseded, with - without - (draft 3): waits for the daily trial cap"
        );
        let (text, _) = render(&Response::LessonEvals { runs: Vec::new() });
        assert_eq!(text, "no eval run of this lesson");
    }

    #[test]
    fn a_reload_names_the_applied_and_the_waiting_sections() {
        let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect();
        let (text, ok) = render(&Response::Reloaded {
            applied: names(&["system", "camel"]),
            restart: names(&["ui"]),
            notes: names(&["[tools] tick_writes is retired"]),
            held: None,
        });
        assert!(ok);
        assert_eq!(
            text,
            "applied: system, camel\nat the next start of `lg serve`: ui\n\
             note: [tools] tick_writes is retired"
        );
        let (text, _) = render(&Response::Reloaded {
            applied: Vec::new(),
            restart: Vec::new(),
            notes: Vec::new(),
            held: None,
        });
        assert_eq!(text, "the config changed nothing that runs");
    }

    #[test]
    fn the_history_names_its_owner() {
        let (text, ok) = render(&Response::Conversations {
            entries: Vec::new(),
            keep_days: 30,
            partial: false,
            owner: Some(String::from("bob")),
        });
        assert!(ok);
        assert_eq!(
            text,
            format!("owner: bob\n{}\nno conversation yet", keep_line(30))
        );
    }

    #[test]
    fn a_history_of_an_older_daemon_has_no_owner_line() {
        let line = r#"{"kind":"conversations","entries":[],"keep_days":30,"partial":false}"#;
        let answer: Response = serde_json::from_str(line).unwrap();
        let (text, _) = render(&answer);
        assert_eq!(text, format!("{}\nno conversation yet", keep_line(30)));
    }

    #[test]
    fn a_reload_of_a_profile_section_has_no_empty_applied_line() {
        let (text, _) = render(&Response::Reloaded {
            applied: Vec::new(),
            restart: vec![String::from("ui")],
            notes: Vec::new(),
            held: None,
        });
        assert!(!text.contains("applied:"), "{text}");
    }

    /// Issue 487: an op that waits for a decision finishes on the old
    /// profile, and the answer of the reload says so.
    #[test]
    fn a_reload_names_what_a_waiting_message_does_not_see() {
        let (text, ok) = render(&Response::Reloaded {
            applied: vec![String::from("system"), String::from("camel")],
            restart: Vec::new(),
            notes: Vec::new(),
            held: Some(HeldSections {
                approval: 3,
                sections: vec![String::from("system")],
            }),
        });
        assert!(ok);
        assert_eq!(
            text,
            "applied: system, camel\nfrom the next message: system. Request #3 \
             waits for you, and its message finishes with the old values"
        );
    }

    #[test]
    fn an_old_reload_answer_with_profile_names_still_decodes() {
        let line = r#"{"kind":"reloaded","applied":[],"restart":[],"profile":["system"]}"#;
        let answer: Response = serde_json::from_str(line).unwrap();
        assert_eq!(
            answer,
            Response::Reloaded {
                applied: Vec::new(),
                restart: Vec::new(),
                notes: Vec::new(),
                held: None,
            }
        );
    }

    #[test]
    fn the_thread_ends_with_the_news_that_left_the_window() {
        let earlier = vec![crate::protocol::KeptNews {
            id: 1,
            anchor: crate::protocol::SeenMark::default(),
            text: String::from("The build broke."),
        }];
        let turns = vec![Turn {
            from: Speaker::Person,
            text: String::from("hi"),
        }];
        let (text, ok) = render(&Response::Thread {
            turns,
            earlier: earlier.clone(),
            kept: 1,
        });
        assert!(ok);
        assert_eq!(
            text,
            "you: hi\n\nlittleguy (on its own, earlier): The build broke."
        );
        // A new conversation has no turns, but the news still shows.
        let (text, _) = render(&Response::Thread {
            turns: Vec::new(),
            earlier,
            kept: 1,
        });
        assert_eq!(text, "littleguy (on its own, earlier): The build broke.");
    }

    /// Issue #384: a write of the metaskill says so, and prints no list
    /// of the skills. A failed sync and a refusal still show.
    #[test]
    fn a_metaskill_command_says_what_it_did() {
        let mut listing = serde_json::json!({
            "kind": "skills", "skills": [], "invalid": [], "drafts": [],
            "metaskill": {"text": "# Metaskill\n", "shipped": false,
                          "digest": "0123456789abcdef", "sections": [],
                          "max_section_chars": 1500},
        });
        let read = |value: &serde_json::Value| serde_json::from_value::<Response>(value.clone());
        let done = render_metaskill_done(&read(&listing).unwrap(), "the metaskill is written");
        let line = "the metaskill is written\n\
                    metaskill · edited · version 0123456789ab · mode shelf";
        assert_eq!(done, (line.to_owned(), true));

        listing["sync_failure"] = "no space".into();
        let (text, ok) =
            render_metaskill_done(&read(&listing).unwrap(), "the metaskill is written");
        assert!(ok);
        assert_eq!(text, format!("error: no space\n{line}"));

        let refused = Response::Error {
            message: String::from("the metaskill is not written: x"),
        };
        assert_eq!(render_metaskill_done(&refused, "done"), render(&refused));
    }

    #[test]
    fn the_listing_ends_with_the_metaskill_and_its_version() {
        let response: Response = serde_json::from_value(serde_json::json!({
            "kind": "skills", "skills": [], "invalid": [], "drafts": [],
            "metaskill": {"text": "# Metaskill\n", "shipped": true,
                          "digest": "0123456789abcdef", "sections": [],
                          "max_section_chars": 1500},
        }))
        .unwrap();
        let (text, ok) = render(&response);
        assert!(ok);
        assert!(
            text.ends_with("metaskill · the starting text · version 0123456789ab · mode shelf"),
            "{text}"
        );
        let refused: Response = serde_json::from_value(serde_json::json!({
            "kind": "metaskill",
            "metaskill": {"text": "## Read\n", "shipped": false, "digest": "d",
                          "problems": ["the section \"Read\" is empty"],
                          "sections": [], "max_section_chars": 1500},
        }))
        .unwrap();
        assert_eq!(
            render(&refused).0,
            "metaskill · the file is refused, so the starting text counts · version d · mode shelf\n\n\
             ## Read\n\
             problem: the section \"Read\" is empty"
        );
        let written: Response = serde_json::from_value(serde_json::json!({
            "kind": "metaskill",
            "metaskill": {"text": "## Read\n", "shipped": true, "digest": "d",
                          "sections": [], "max_section_chars": 1500, "mode": "metaskill",
                          "task_skills": [{"id": 2, "source": "tool", "metaskill": "d",
                                           "text": "1. Do.\n", "model": "m", "at_ms": 1}]},
        }))
        .unwrap();
        assert!(
            render(&written)
                .0
                .ends_with("mode metaskill\n\n## Read\n\ntask skill #2 · tool · no outcome · version d · m\n1. Do."),
            "{}",
            render(&written).0
        );
        let edited: Response = serde_json::from_value(serde_json::json!({
            "kind": "metaskill",
            "metaskill": {"text": "## Read\n", "shipped": true, "digest": "d",
                          "sections": [], "max_section_chars": 1500,
                          "edits": [{"id": 3, "section": "Repair once", "body": "Retry once.\n",
                                     "null_hypothesis": "No retry.", "status": "draft",
                                     "verdict": "gain", "with_mean": 800, "without_mean": 500,
                                     "note": "fixed 1, broken 0, held 0 of 1 cases",
                                     "created_ms": 1}]},
        }))
        .unwrap();
        assert!(
            render(&edited).0.ends_with(
                "edit #3 · Repair once · draft · evals gain · 800 with, 500 without, of 1000\n\
                 fixed 1, broken 0, held 0 of 1 cases\n\
                 null hypothesis: No retry.\n\
                 Retry once."
            ),
            "{}",
            render(&edited).0
        );
        let compared: Response = serde_json::from_value(serde_json::json!({
            "kind": "metaskill",
            "metaskill": {"text": "## Read\n", "shipped": true, "digest": "d",
                          "sections": [], "max_section_chars": 1500,
                          "procedure_skills": ["fix-ci"],
                          "comparison": {"run": 9, "state": "no_gain", "metaskill_mean": 400,
                                         "shelf_mean": 600, "note": "fixed 0, broken 1, held 0 of 1 cases",
                                         "cases": [{"task": "Ship it.", "metaskill_mean": 400}],
                                         "created_ms": 1}},
        }))
        .unwrap();
        assert!(
            render(&compared).0.ends_with(
                "modes compared #9 · no_gain · 400 metaskill, 600 shelf, of 1000\n\
                 fixed 0, broken 1, held 0 of 1 cases\n  \
                 400 metaskill, - shelf: Ship it.\n\
                 procedure skills, dropped in the metaskill arm: fix-ci"
            ),
            "{}",
            render(&compared).0
        );
    }

    #[test]
    fn the_dry_run_prints_each_op_with_the_answer_of_the_model() {
        let response: Response = serde_json::from_value(serde_json::json!({
            "kind": "kept_vets",
            "unread": ["lost"],
            "vets": [
                {"subject": "skill", "name": "tidy",
                 "vet": {"verdict": "clear", "ops": [], "flags": [], "model": "", "at_ms": 1}},
                {"subject": "script", "name": "post",
                 "vet": {"verdict": "flag", "flags": ["sends_out@2"], "model": "m", "at_ms": 1,
                         "note": "it posts the notes",
                         "ops": [{"kind": "sends_out", "line": 2, "matched": "curl",
                                  "severity": "high", "justification": "", "flags": true}]}}
            ]
        }))
        .unwrap();
        let (text, ok) = render(&response);
        assert!(ok);
        assert_eq!(
            text,
            "skill tidy · vet clear\n\
             script post · vet flag: sends_out@2\n\
             \x20 note: it posts the notes\n\
             \x20 sends_out@2 high, flags: \"curl\". no justification\n\
             script lost · not vetted: its file does not read\n\
             dry run: 2 vetted, 1 flagged. No listing changes."
        );
    }

    #[test]
    fn a_recall_marks_a_hit_that_is_not_current() {
        assert_eq!(render_recalled(&[], None), "nothing found");
        let hit = |text: &str, current| crate::protocol::RecallHit {
            kind: String::from("fact"),
            text: text.to_owned(),
            score_permille: 500,
            current,
            block: None,
            name: None,
            at: Some(String::from("2026-12-08T09:00:00Z")),
            undated: false,
            quote: None,
            support: None,
            missing: None,
            disputed: false,
            via: None,
        };
        assert_eq!(
            render_recalled(&[hit("Dr Costa", true), hit("Dr Silva", false)], None),
            "[fact 2026-12-08T09:00:00Z] Dr Costa\n\
             [fact 2026-12-08T09:00:00Z (not current)] Dr Silva"
        );
    }

    #[test]
    fn the_diary_shows_each_day_with_its_bar() {
        use littleguy_core::diary::Day;
        let mut today = Day::new(String::from("Thu 2026-12-10"), 0, 1);
        today.calls = 12;
        today.cost_usd_micros = 42_000;
        today.unpriced_calls = 1;
        today.ticks = 24;
        today.quiet_ticks = 20;
        today.bar = 100;
        let mut yesterday = Day::new(String::from("Wed 2026-12-09"), 0, 1);
        yesterday.calls = 1;
        yesterday.cost_usd_micros = 1;
        yesterday.ticks = 1;
        yesterday.quiet_ticks = 1;
        yesterday.bar = 1;
        assert_eq!(
            render_diary("UTC", true, &[today, yesterday]),
            "days in UTC, today first\n\
             Thu 2026-12-10  ##########   12 calls      $0.042+  24 ticks, 4 with a model call\n\
             Wed 2026-12-09  #             1 call     $0.000001  1 tick, 0 with a model call\n\
             the tick log keeps its newest rows only, so older ticks are gone"
        );
    }

    #[test]
    fn the_reversibility_counters_show_the_share_and_each_cell() {
        use autumn_harvest_agent::reversibility::RevCounters;

        assert_eq!(
            render_reversibility("off", None, &[]),
            "reversibility: off\n\
             no counters: set [reversibility] mode = \"shadow\" to count what enforce would do"
        );
        assert!(render_reversibility("shadow", None, &[]).ends_with("they start with the next op"));

        let demoted = [crate::protocol::DemotedTool {
            tool: String::from("note"),
            violations: 2,
        }];
        let text = render_reversibility("enforce", None, &demoted);
        assert!(text.contains("`note` broke its class 2 times"), "{text}");
        assert!(text.contains("`lg reversibility clear note`"), "{text}");

        let mut counters = RevCounters::default();
        counters.calls.declared.write_irreversible = 3;
        counters.calls.harness_verified.internal_clean = 5;
        counters.attended_calls.declared.write_irreversible = 3;
        counters.would_ask.write_irreversible = 3;
        counters.pivot_asks = 1;
        counters.units = 2;
        counters.unknown.rerun = 1;
        counters.shadow_starts = 2;
        let off = render_reversibility("off", Some(&counters), &[]);
        assert_eq!(
            off.lines().nth(1),
            Some("the mode is off: these counts are from earlier ops, and no new call counts")
        );
        let text = render_reversibility("shadow", Some(&counters), &[]);
        assert!(!text.contains("earlier ops"), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "reversibility: shadow");
        assert_eq!(
            lines[1],
            "4 of 8 calls would have stopped under enforce (50.0%)"
        );
        assert_eq!(
            lines[2],
            "3 calls ran while a person watched, over 2 ops in shadow"
        );
        assert!(lines[3].starts_with("  ask         write, irreversible"));
        assert!(lines[3].ends_with(" 3"));
        assert!(lines[4].starts_with("  pivot asks"));
        assert!(lines[5].contains("the pivot asks can be too many"));
        assert_eq!(lines[6], "units 2, violations 0");
        assert_eq!(lines[7], "unknown outcomes: rerun 1");
        // Under `enforce`, the text does not speak of shadow (issue #659).
        counters.shadow_starts = 0;
        counters.enforce_starts = 2;
        let text = render_reversibility("enforce", Some(&counters), &[]);
        assert!(
            text.contains("4 of 8 calls stopped under enforce"),
            "{text}"
        );
        assert!(text.contains("over 2 ops in enforce"), "{text}");
        assert!(
            !text.contains("shadow") && !text.contains("would"),
            "{text}"
        );
    }

    #[test]
    fn the_sources_list_each_host_with_the_verdict() {
        use littleguy_core::sources::{DAY_MS, HostReads, tally};

        let now = 1_797_422_400_000;
        let host = |name: &str, pages, thin| HostReads {
            host: name.to_owned(),
            pages,
            thin,
            last_ms: now - 2 * DAY_MS,
        };
        let sources = tally(
            &[host("arxiv.org", 18, 0), host("notion.site", 3, 3)],
            vec![(String::from("empty_root"), 3)],
        );
        let text = render_sources(now, 14, true, &sources);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("the last 14 days: a browser would help. 3 of 21 pages"));
        assert!(lines[1].starts_with("the fetch log keeps its newest rows only"));
        assert!(lines[2].starts_with("arxiv.org") && lines[2].contains("18 pages, last 2 d ago"));
        assert!(lines[3].contains("3 thin") && lines[3].ends_with("[mostly thin]"));
        assert_eq!(lines[4], "thin, by reason: empty_root 3");
        assert_eq!(
            render_sources(now, 14, false, &tally(&[], Vec::new())),
            "the last 14 days: too few pages. 0 pages read in this window: too few to judge. \
             A verdict needs 20 pages or more."
        );
    }

    #[test]
    fn the_shelf_lists_the_idle_skills_first_with_the_advice() {
        use littleguy_core::shelf::{DAY_MS, Kept, Loads, listing_chars, since_ms, tally};

        let now = 1_797_336_000_000;
        let kept = |name: &str, listed: bool| Kept {
            name: name.to_owned(),
            changed_ms: Some(now - 60 * DAY_MS),
            listed,
            listing_chars: listing_chars(name, "Does it."),
        };
        let shelf = tally(
            &[kept("read-a-page", false), kept("weekly-review", true)],
            &[Loads {
                name: String::from("read-a-page"),
                loaded: 3,
                named: 2,
                last_ms: Some(now - 2 * 3_600_000),
            }],
            since_ms(now, 28),
            now,
        );
        let text = render_shelf(now, 28, true, true, &shelf);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "2 kept skills, the last 28 days: 1 idle");
        assert!(lines[1].contains("older loads of the window are gone"));
        assert!(lines[2].starts_with("idle   weekly-review"));
        assert!(lines[2].ends_with("loaded 0  [in the prompt]"));
        assert!(lines[3].starts_with("used   read-a-page"));
        assert!(
            lines[3].contains("loaded 3, named 2, last 2 h ago"),
            "{}",
            lines[3]
        );
        assert!(lines[4].starts_with("1 idle skill sits in each system prompt"));
        assert_eq!(
            render_shelf(now, 28, false, true, &tally(&[], &[], 0, now)),
            "no kept skill"
        );
    }

    #[test]
    fn the_brief_wait_lists_each_morning_and_the_line_to_paste() {
        use littleguy_core::brief_wait::{Brief, Day, tally};
        let mut days: Vec<Day> = (1..=5)
            .map(|n| Day {
                date: format!("2026-12-0{n}"),
                brief: 450,
                moved: false,
                turns: vec![550],
            })
            .collect();
        days.push(Day {
            date: String::from("2026-12-06"),
            brief: 450,
            moved: false,
            turns: vec![400],
        });
        days.push(Day {
            date: String::from("2026-12-07"),
            brief: 435,
            moved: true,
            turns: Vec::new(),
        });
        let brief = Brief {
            schedule: String::from("30 7 * * *"),
            zone: String::from("UTC"),
        };
        let text = render_brief_wait(28, false, Some(&brief), &tally(&days));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "the brief at \"30 7 * * *\" in UTC, the last 28 days: 7 mornings, \
             you wrote after it on 5, before it on 1, not at all on 1"
        );
        assert_eq!(lines[1], "median wait 1h 40m");
        assert_eq!(
            lines[2],
            "2026-12-07  brief 07:15 (not the slot of today)  no turn"
        );
        assert_eq!(
            lines[3],
            "2026-12-06  brief 07:30  first turn 06:40, before the brief"
        );
        assert_eq!(
            lines[4],
            "2026-12-05  brief 07:30  first turn 09:10 (+1h 40m)"
        );
        assert!(
            lines[lines.len() - 2].ends_with(
                "set this in the [brief] section of lg.toml, keep its other keys, and run lg reload:"
            ),
            "{text}"
        );
        assert_eq!(lines[lines.len() - 1], "schedule = \"55 8 * * *\"");
        assert_eq!(
            render_brief_wait(28, true, None, &tally(&[])),
            "old runs or old briefs are gone, so mornings of the window may miss turns or be missing\n\
             lg.toml has no [brief], so no brief waits. Add one to get a morning brief."
        );
        // Issue 415: 1 takes no plural, and today is not silent yet.
        let today = tally(&days[6..]).on("2026-12-07");
        let text = render_brief_wait(1, false, Some(&brief), &today);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "the brief at \"30 7 * * *\" in UTC, the last 1 day: 1 morning, \
             you wrote after it on 0, before it on 0, not at all on 0, not yet today"
        );
        assert_eq!(
            lines[1],
            "2026-12-07  brief 07:15 (not the slot of today)  no turn yet"
        );
    }

    #[test]
    fn the_rhythm_marks_each_hour_and_names_the_quiet_line() {
        use littleguy_core::rhythm::{Heartbeat, tally};
        // Two turns at each hour from 07:00 to 22:59 on Monday, four at
        // 09:00 on Sunday.
        let mut moments: Vec<(usize, usize)> =
            (7..23).flat_map(|hour| [(0, hour), (0, hour)]).collect();
        moments.extend([(6, 9); 4]);
        let rhythm = tally(&moments, 7);
        let beat = Heartbeat {
            quiet: None,
            zone: String::from("UTC"),
        };
        assert_eq!(
            render_rhythm("UTC", 28, true, &rhythm, Some(&beat)),
            "36 turns of the web and the CLI in the last 28 days, by hour in UTC\n     0         1         2\n     012345678901234567890123\nMon  .......++++++++++++++++.\nTue  ........................\nWed  ........................\nThu  ........................\nFri  ........................\nSat  ........................\nSun  .........#..............\nthe runtime keeps the runs of [runs] keep_days only, so older turns may be gone\nYou never wrote from 23:00 to 07:00. To keep the heartbeat quiet then, set this in the [heartbeat] section of lg.toml, keep its other keys, and run lg reload:\nquiet = \"23:00-07:00\""
        );
    }

    #[test]
    fn a_find_marks_each_hit_and_names_its_conversation() {
        use littleguy_core::find::{Hit, Snippet};
        // Issue #287: the CLI says what the web says.
        assert_eq!(
            render_found("tea", &[], false),
            "no turn that you wrote holds \"tea\""
        );
        let hits = [
            Hit {
                conversation: 9,
                seq: 12,
                // 2026-11-09T06:00:00Z.
                at_ms: 1_794_204_000_000,
                live: true,
                snippet: Snippet {
                    before: String::from("green "),
                    hit: String::from("Tea"),
                    after: String::from(" please"),
                    cut_before: true,
                    cut_after: false,
                },
            },
            Hit {
                conversation: 3,
                seq: 3,
                at_ms: 1_794_204_000_000 - 3_600_000,
                live: false,
                snippet: Snippet {
                    before: String::new(),
                    hit: String::from("tea"),
                    after: String::from(" time"),
                    cut_before: false,
                    cut_after: true,
                },
            },
        ];
        assert_eq!(
            render_found("tea", &hits, true),
            "2026-11-09 06:00 UTC  #9 (now)  …green [Tea] please\n\
             2026-11-09 05:00 UTC  #3  [tea] time…\n\
             older turns hold it too; the newest 2 show"
        );
    }

    #[test]
    fn a_find_marks_the_hit_with_a_pair_that_the_snippet_does_not_hold() {
        use littleguy_core::find::{Hit, Snippet};
        let hit = |before: &str, after: &str| Hit {
            conversation: 4,
            seq: 4,
            // 2026-11-09T06:00:00Z.
            at_ms: 1_794_204_000_000,
            live: false,
            snippet: Snippet {
                before: before.to_owned(),
                hit: String::from("littleguy clock"),
                after: after.to_owned(),
                cut_before: false,
                cut_after: false,
            },
        };
        // Issue #287: brackets in the turn gave `[[littleguy clock]]`.
        assert_eq!(
            render_found("littleguy clock", &[hit("[", "] 9:00")], false),
            "2026-11-09 06:00 UTC  #4  [⟦littleguy clock⟧] 9:00"
        );
        assert_eq!(
            render_found("littleguy clock", &[hit("⟦[", "]⟧")], false),
            "2026-11-09 06:00 UTC  #4  ⟦[«littleguy clock»]⟧"
        );
        assert_eq!(
            render_found("littleguy clock", &[hit("the ", " line")], false),
            "2026-11-09 06:00 UTC  #4  the [littleguy clock] line"
        );
        // When the snippet holds each pair, the mark is the first pair.
        assert_eq!(
            render_found("littleguy clock", &[hit("[⟦«", "»⟧]")], false),
            "2026-11-09 06:00 UTC  #4  [⟦«[littleguy clock]»⟧]"
        );
        // A bracket in the hit counts too.
        let mut inside = hit("", "");
        inside.snippet.hit = String::from("a]b");
        assert_eq!(
            render_found("a]b", &[inside], false),
            "2026-11-09 06:00 UTC  #4  ⟦a]b⟧"
        );
    }

    #[test]
    fn the_look_back_list_shows_each_tally_and_each_tick() {
        use littleguy_core::lately::{Tally, Tick};
        // 2026-11-09T06:00:00Z.
        let now = 1_794_204_000_000;
        let hour = 3_600_000;
        assert_eq!(
            render_lately(now, 24, false, &[], &[]),
            "nothing ran on its own in the last 24 h"
        );
        let tallies = [Tally {
            kind: String::from("heartbeat"),
            ran: 2,
            quiet: 1,
            longest_minutes: 3,
        }];
        let ticks = [Tick {
            kind: String::from("heartbeat"),
            due_ms: now - hour - 180_000,
            seen_ms: now - hour,
            outcome: String::from("ran"),
        }];
        assert_eq!(
            render_lately(now, 24, true, &tallies, &ticks),
            "heartbeat: 2 ran, 1 with no model call, longest 3 min\n\
             the tick log keeps its newest rows only, so older ticks of the window are gone\n\
             2026-11-09 05:00 UTC  1 h ago          heartbeat, 3 min: ran"
        );
    }

    #[test]
    fn the_look_ahead_list_shows_the_beat_the_timer_and_each_wake() {
        use littleguy_core::ahead::{Entry, Reason};
        // 2026-11-09T06:00:00Z.
        let now = 1_794_204_000_000;
        let hour = 3_600_000;
        assert_eq!(
            render_ahead(now, 48, None, None, &[]),
            "nothing wakes the assistant in the next 48 h"
        );
        let beat = crate::protocol::AheadBeat {
            every_minutes: 60,
            quiet: Some(String::from("22:00-08:00")),
            timezone: String::from("UTC"),
            research: true,
        };
        let entries = [
            Entry {
                at_ms: now + hour,
                reason: Reason::Heartbeat,
                id: None,
                slot: None,
                about: String::new(),
                spends: Some(false),
            },
            Entry {
                at_ms: now + 3 * hour,
                reason: Reason::Booked,
                id: Some(4),
                slot: None,
                about: String::from("the deploy"),
                spends: None,
            },
        ];
        assert_eq!(
            render_ahead(now, 48, Some(now + hour), Some(&beat), &entries),
            "heartbeat: every 60 min, quiet 22:00-08:00 UTC\n\
             engine timer: 2026-11-09 07:00 UTC (in 1 h)\n\
             2026-11-09 07:00 UTC  in 1 h         heartbeat (skips, with no model call)\n\
             2026-11-09 09:00 UTC  in 3 h         booked wake 4: the deploy"
        );
    }

    /// Issue 237: the model writes the text of a booked wake. A bidi
    /// override in it shows as a mark, so it cannot reverse the line.
    #[test]
    fn the_look_ahead_list_marks_each_hidden_character_of_a_wake() {
        use littleguy_core::ahead::{Entry, Reason};
        let now = 1_794_204_000_000;
        let entries = [Entry {
            at_ms: now + 60_000,
            reason: Reason::Booked,
            id: Some(1),
            slot: None,
            about: String::from("check \u{202e}ih\u{200b}"),
            spends: None,
        }];
        let text = render_ahead(now, 48, None, None, &entries);
        assert!(
            text.ends_with("booked wake 1: check <U+202E>ih<U+200B>"),
            "{text}"
        );
        assert!(!text.contains('\u{202e}'), "{text}");
    }

    /// Issue 237: a line feed in the text of a wake cannot add a line,
    /// such as a fake heartbeat, to the list.
    #[test]
    fn a_line_break_in_a_wake_stays_on_its_line() {
        use littleguy_core::ahead::{Entry, Reason};
        let now = 1_794_204_000_000;
        let entries = [Entry {
            at_ms: now + 60_000,
            reason: Reason::Booked,
            id: Some(1),
            slot: None,
            about: String::from("a\nb\tc\rd"),
            spends: None,
        }];
        let text = render_ahead(now, 48, None, None, &entries);
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(
            text.ends_with("booked wake 1: a<U+000A>b<U+0009>c<U+000D>d"),
            "{text}"
        );
    }

    #[test]
    fn an_entry_that_left_shows_its_block_its_new_text_and_its_labels() {
        use crate::protocol::LeftEntry;
        assert_eq!(render_left(&[]), "no entry left a memory block");
        let entries = [
            LeftEntry {
                block: String::from("memory"),
                entry: String::from("mark likes tea"),
                labels: vec![String::from("private")],
                replaced_by: Some(String::from("mark likes green tea")),
                at_ms: 2,
            },
            LeftEntry {
                block: String::from("user"),
                entry: String::from("mark lives in Ohio"),
                labels: Vec::new(),
                replaced_by: None,
                at_ms: 1,
            },
        ];
        assert_eq!(
            render_left(&entries),
            "[memory] mark likes tea -> mark likes green tea (labels: private)\n\
             [user] mark lives in Ohio"
        );
    }

    #[test]
    fn the_spend_lists_each_model_and_a_total() {
        assert_eq!(
            render_spend(&[], &[], false),
            "no model calls in this window"
        );
        let row = |model: &str, cost, unpriced| ModelSpend {
            model: model.to_owned(),
            calls: 3,
            input_tokens: 900,
            output_tokens: 120,
            cost_usd_micros: cost,
            unpriced_calls: unpriced,
        };
        assert_eq!(
            render_spend(
                &[row("sonnet", 1_234_567, 0), row("haiku", 5_000, 0)],
                &[],
                false
            ),
            "sonnet: 3 calls, 900 in, 120 out, $1.234567\n\
             haiku: 3 calls, 900 in, 120 out, $0.005\n\
             total: $1.239567"
        );
        // An unpriced call makes the cost a floor.
        assert_eq!(
            render_spend(&[row("free", 0, 2)], &[], false),
            "free: 3 calls, 900 in, 120 out, $0.00+\ntotal: $0.00+"
        );
        let one = ModelSpend {
            calls: 1,
            ..row("one", 1, 0)
        };
        assert_eq!(
            render_spend(&[one], &[], true),
            "one: 1 call, 900 in, 120 out, $0.000001\n\
             total: $0.000001\n\
             the ledger keeps the runs of [runs] keep_days only, so older calls may be gone"
        );
    }

    /// ADR `a-side-thread-shows-its-cost`: the lines of the chats add up to
    /// the total.
    #[test]
    fn the_spend_shows_each_chat() {
        let row = |model: &str, cost, unpriced| ModelSpend {
            model: model.to_owned(),
            calls: 2,
            input_tokens: 900,
            output_tokens: 120,
            cost_usd_micros: cost,
            unpriced_calls: unpriced,
        };
        let thread = |id, name: &str, models| ThreadSpend {
            thread: littleguy_core::SubthreadId::new(id).unwrap(),
            name: name.to_owned(),
            models,
        };
        let models = [
            row("opus", 6_000, 0),
            row("haiku (threads)", 0, 2),
            row("sonnet (threads)", 3_000, 0),
        ];
        let threads = [
            thread(4, "Docs\n#9 fake", vec![row("sonnet", 3_000, 0)]),
            thread(2, "Tests", vec![row("haiku", 0, 2)]),
        ];
        let text = render_spend(&models, &threads, false);
        let (_, chats) = text.split_once("total: $0.009+\n").unwrap();
        let lines: Vec<&str> = chats.lines().collect();
        assert_eq!(lines.len(), 4, "a name adds no line: {text}");
        assert_eq!(lines[0], "by chat:");
        assert_eq!(lines[1], "  main chat: 2 calls, 900 in, 120 out, $0.006");
        assert!(lines[2].starts_with("  #4 Docs"), "{text}");
        assert!(lines[2].ends_with(" [sonnet]: 2 calls, 900 in, 120 out, $0.003"));
        assert_eq!(
            lines[3],
            "  #2 Tests [haiku]: 2 calls, 900 in, 120 out, $0.00+"
        );
        // A long list ends with the sum of the rest.
        let many: Vec<_> = (1..=12)
            .map(|id| thread(id, "T", vec![row("sonnet", 1_000, 0)]))
            .collect();
        let all: Vec<_> = many.iter().flat_map(|one| one.models.clone()).collect();
        let text = render_spend(&all, &many, false);
        assert_eq!(
            text.lines().filter(|line| line.starts_with("  #")).count(),
            10
        );
        assert!(
            text.ends_with("\n  2 more threads: 4 calls, 1800 in, 240 out, $0.002"),
            "{text}"
        );
    }

    /// `lg scripts` names the vet of each draft and script, with each
    /// flag (ADR `a-skill-is-vetted-for-its-use`).
    #[test]
    fn the_scripts_listing_names_each_vet() {
        let vet = |verdict: &str, flags: &[&str]| crate::protocol::VetEntry {
            verdict: verdict.to_owned(),
            ops: Vec::new(),
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
            note: None,
            model: String::from("m"),
            at_ms: 0,
        };
        let draft = ScriptDraftEntry {
            purpose: String::from("Rotate the token."),
            vet: Some(vet("flag", &["sends_out@2"])),
            id: 2,
            name: String::from("rotate"),
            runtime: String::from("sh"),
            description: String::from("Rotate."),
            code: String::from("echo\n"),
            digest: String::from("ab"),
            revises: false,
            created_ms: 0,
            usage: None,
        };
        assert_eq!(
            render_scripts("/s", &[draft], &[], &[]),
            "draft 2: rotate waits for you · vet flag: sends_out@2"
        );
        assert_eq!(vet_words(Some(&vet("note", &[]))), " · vet note");
        assert_eq!(vet_words(None), "");
        // A kept skill shows its vet too: an add is never refused.
        let skill: SkillEntry = serde_json::from_value(serde_json::json!({
            "name": "deploy", "description": "Ship.", "body": "b", "path": "p",
            "vet": {"verdict": "flag", "flags": ["reads_secret@3"], "at_ms": 0}
        }))
        .unwrap();
        assert_eq!(
            render_skills(&[skill], &[], &[], None),
            "deploy: Ship. · vet flag: reads_secret@3"
        );
    }

    #[test]
    fn the_scripts_listing_names_drafts_drift_and_runs() {
        let draft = ScriptDraftEntry {
            purpose: String::new(),
            vet: None,
            id: 2,
            name: String::from("walk-repo"),
            runtime: String::from("python3"),
            description: String::from("Walk a repository."),
            code: String::from("print(1)\n"),
            digest: String::from("ab"),
            revises: true,
            created_ms: 0,
            usage: None,
        };
        let script = ScriptEntry {
            vet: None,
            name: String::from("walk-repo"),
            runtime: String::from("python3"),
            description: String::from("Walk a repository."),
            path: String::from("/s/walk-repo.py"),
            sha256: String::from("cd"),
            code: None,
            drifted: true,
            fault: Some(ScriptFault::Changed),
            accepted_ms: 0,
            usage: None,
            unnamed_exits: Vec::new(),
        };
        let run = ScriptRunEntry {
            name: String::from("walk-repo"),
            args: vec![String::from("a b")],
            stdin: Some(String::from("xyz")),
            outcome: String::from("exited 0"),
            duration_ms: 4,
            at_ms: 0,
            runs: 1,
        };
        let (text, ok) = render(&Response::Scripts {
            dir: String::from("/s"),
            network: false,
            drafts: vec![draft.clone()],
            scripts: vec![script.clone()],
            runs: vec![run],
        });
        assert!(ok);
        assert!(
            text.contains(
                "walk-repo [python3]: Walk a repository. (it does not run: its file changed"
            ),
            "{text}"
        );
        assert!(
            text.contains("draft 2: walk-repo waits for you, revises the script"),
            "{text}"
        );
        assert!(
            text.contains(r#"walk-repo ["a b"] stdin 3 chars: exited 0"#),
            "{text}"
        );
        let empty = render(&Response::Scripts {
            dir: String::from("/s"),
            network: false,
            drafts: Vec::new(),
            scripts: Vec::new(),
            runs: Vec::new(),
        });
        assert_eq!(empty.0, "no scripts in /s yet");
        // Issue 118: a missing file names the folder, not a change.
        let moved = ScriptEntry {
            fault: Some(ScriptFault::Missing {
                dir: String::from("/new"),
            }),
            ..script.clone()
        };
        let line = render_scripts("/new", &[], &[moved], &[]);
        assert!(
            line.contains("(it does not run: its file is not in /new. Move the file"),
            "{line}"
        );
        assert!(!line.contains("its file changed"), "{line}");
        // An older daemon sends no fault.
        let older = ScriptEntry {
            fault: None,
            ..script
        };
        let line = render_scripts("/s", &[], &[older], &[]);
        assert!(
            line.ends_with("Walk a repository. (it does not run) (no declared usage)"),
            "{line}"
        );
        let shown = render_script_draft(&draft);
        assert!(
            shown.starts_with("draft 2: walk-repo [python3]\nreplaces"),
            "{shown}"
        );
        assert!(shown.ends_with("print(1)\n"), "{shown}");
    }

    /// `lg skills` names the vet of each draft, with each flag.
    #[test]
    fn the_skills_listing_names_the_vet_of_each_draft() {
        let draft = |id: i64, vet: serde_json::Value| {
            serde_json::from_value::<SkillDraftEntry>(serde_json::json!({
                "id": id, "name": "tidy", "description": "d", "body": "b",
                "created_ms": 1, "revises": false, "vet": vet
            }))
            .unwrap()
        };
        let drafts = [
            draft(
                1,
                serde_json::json!({"verdict": "flag", "flags": ["reads_secret@3"], "at_ms": 1}),
            ),
            draft(2, serde_json::json!({"verdict": "note", "at_ms": 1})),
            draft(3, serde_json::Value::Null),
        ];
        assert_eq!(
            render_skills(&[], &[], &drafts, None),
            "draft 1: tidy waits for you · vet flag: reads_secret@3\n\
             draft 2: tidy waits for you · vet note\n\
             draft 3: tidy waits for you"
        );
    }

    /// With the gate, `lg skills` names the model that each skill is
    /// validated on. Without it, the line stays as it was.
    #[test]
    fn the_skills_listing_names_the_model_of_each_validation() {
        let skill = SkillEntry {
            vet: None,
            record: None,
            kept_cases: Vec::new(),
            kept_mean: None,
            merged_from: Vec::new(),
            name: String::from("deploy"),
            description: String::from("Ship."),
            body: String::new(),
            author: None,
            path: String::from("/s/deploy/SKILL.md"),
            validated: Some(crate::protocol::SkillValidation {
                model: String::from("m1"),
                at_ms: 1,
                cases_changed: false,
                text_changed: false,
            }),
        };
        let gate = crate::protocol::EvalGate {
            on: true,
            trials: 5,
            margin: 200,
            trials_today: 0,
            daily_trials: 60,
            fired: 0,
            finished: 0,
            model: Some(String::from("m2")),
            vet_labels: Vec::new(),
        };
        assert_eq!(
            render_skills(std::slice::from_ref(&skill), &[], &[], Some(&gate)),
            "deploy: Ship. (not validated on m2: last validated on m1)"
        );
        assert_eq!(
            render_skills(std::slice::from_ref(&skill), &[], &[], None),
            "deploy: Ship."
        );
        let labelled = crate::protocol::EvalGate {
            vet_labels: vec![crate::protocol::VetLabelsEntry {
                prompt: String::from("vet-1"),
                flags: 4,
                cleared: 1,
                passed: 9,
                declined: 0,
            }],
            ..gate
        };
        assert_eq!(
            render_skills(&[], &[], &[], Some(&labelled)),
            "no skills yet\nvet vet-1: the owner cleared 1 of 4 flags, and declined 0 of 9 passed drafts"
        );
    }

    /// The preview shows the interface that an accept enforces, so two
    /// drafts with the same code and another usage read apart.
    #[test]
    fn the_draft_preview_shows_the_usage() {
        let declared = ScriptDraftEntry {
            purpose: String::new(),
            vet: None,
            usage: Some(littleguy_core::script_usage::Usage {
                args: vec![littleguy_core::script_usage::Arg {
                    name: String::from("repo"),
                    pattern: String::from("[a-z]+/[a-z]+"),
                    required: true,
                }],
                exits: vec![littleguy_core::script_usage::Exit {
                    code: 3,
                    meaning: String::from("no such repo"),
                }],
            }),
            id: 2,
            name: String::from("walk-repo"),
            runtime: String::from("sh"),
            description: String::from("Walk."),
            code: String::from("echo hi\n"),
            digest: String::from("ab"),
            revises: false,
            created_ms: 0,
        };
        let shown = render_script_draft(&declared);
        assert!(
            shown.contains(
                "usage: <repo>\n  repo: required, matches [a-z]+/[a-z]+\n  exit 3: no such repo\n\n"
            ),
            "{shown}"
        );
    }

    /// Issue 117: `lg scripts` writes the argv as the Scripts tab does. An
    /// invisible character shows as a JSON escape.
    #[test]
    fn the_run_log_writes_the_argv_as_json() {
        let run = ScriptRunEntry {
            name: String::from("s"),
            args: vec![String::from("x"), String::new(), String::from("a\u{200b}")],
            stdin: None,
            outcome: String::from("exited 0"),
            duration_ms: 0,
            at_ms: 0,
            runs: 1,
        };
        let (text, _) = render(&Response::Scripts {
            dir: String::from("/s"),
            network: false,
            drafts: Vec::new(),
            scripts: Vec::new(),
            runs: vec![run],
        });
        assert!(
            text.contains(r#"s ["x", "", "a\u200b"]: exited 0"#),
            "{text}"
        );
    }

    /// Issue 120: `lg scripts` says when a call ran more than its outcome
    /// shows, as the Scripts tab does.
    #[test]
    fn the_run_log_says_when_a_call_ran_again() {
        let run = |outcome: &str, runs: u32| ScriptRunEntry {
            name: String::from("count"),
            args: Vec::new(),
            stdin: None,
            outcome: outcome.to_owned(),
            duration_ms: 0,
            at_ms: 0,
            runs,
        };
        let text = render_scripts(
            "/s",
            &[],
            &[],
            &[
                run("exited 0", 2),
                run("refused: changed", 1),
                run("exited 0", 1),
                run("refused: changed", 0),
            ],
        );
        assert!(text.contains("count []: exited 0, ran 2 times\n"), "{text}");
        assert!(
            text.contains("count []: refused: changed, ran 1 time before\n"),
            "{text}"
        );
        assert!(text.contains("count []: exited 0\n"), "{text}");
        assert!(text.ends_with("count []: refused: changed"), "{text}");
    }

    /// Issue 342: a refused run names the pattern of the model. Its escape
    /// and carriage return show as marks, as in the draft preview.
    #[test]
    fn a_run_outcome_shows_no_escape_sequence() {
        let run = ScriptRunEntry {
            name: String::from("esc"),
            args: vec![String::from("A")],
            stdin: None,
            outcome: String::from("refused: `w` must match `\u{1b}]0;x\u{7}\r[a-z]+`. Usage: <w>"),
            duration_ms: 0,
            at_ms: 0,
            runs: 0,
        };
        let text = render_scripts("/s", &[], &[], &[run]);
        assert!(
            !text.contains(['\u{1b}', '\u{7}', '\r']),
            "{}",
            text.escape_debug()
        );
        assert!(
            text.contains("must match `<U+001B>]0;x<U+0007><U+000D>[a-z]+`"),
            "{text}"
        );
    }

    /// ADR `memory-is-an-entity-graph`: `lg recall` names the entity that
    /// reached a hit of the graph.
    #[test]
    fn a_recalled_hit_of_the_graph_names_its_entity() {
        let hit = crate::protocol::RecallHit {
            kind: String::from("fact"),
            text: String::from("littleguy | runs on | AletheiaDB"),
            score_permille: 200,
            current: true,
            block: Some(String::from("memory")),
            name: None,
            at: None,
            undated: false,
            quote: None,
            support: None,
            missing: None,
            disputed: false,
            via: Some(crate::protocol::RecallVia {
                entity: String::from("littleguy"),
                seed: String::from("zerg | depends on | littleguy"),
                outside: false,
            }),
        };
        assert_eq!(
            render_recalled(&[hit], None),
            "[fact] littleguy | runs on | AletheiaDB (through littleguy)"
        );
    }

    /// Issue 328: `lg recall` shows the grade of a finding before its text.
    #[test]
    fn a_recalled_finding_shows_its_grade() {
        let hit = |support: Option<&str>, disputed| crate::protocol::RecallHit {
            kind: String::from("finding"),
            text: String::from("It floods.\n> High tide is at noon."),
            score_permille: 500,
            current: true,
            block: None,
            name: Some(String::from("cove")),
            at: Some(String::from("2026-12-08T09:00:00Z")),
            undated: false,
            quote: Some(String::from("High tide is at noon.")),
            support: support.map(str::to_owned),
            missing: None,
            disputed,
            via: None,
        };
        let text = "It floods.\n> High tide is at noon.";
        assert_eq!(
            render_recalled(&[hit(Some("none"), false)], None),
            format!("[finding 2026-12-08T09:00:00Z (support: none)] {text}")
        );
        assert_eq!(
            render_recalled(&[hit(Some("full"), true)], None),
            format!("[finding 2026-12-08T09:00:00Z (support: full) (disputed)] {text}")
        );
        assert_eq!(
            render_recalled(&[hit(None, false)], None),
            format!("[finding 2026-12-08T09:00:00Z] {text}"),
            "the support pass has not read it"
        );
        // The better quote of the support pass is not in the text. Both
        // fields are outside text, so each stays on its line with no
        // control character.
        let better = crate::protocol::RecallHit {
            quote: Some(String::from("The cove floods\u{1b}[2J.")),
            missing: Some(String::from("the\nday")),
            ..hit(Some("partial"), false)
        };
        assert_eq!(
            render_recalled(&[better], None),
            format!(
                "[finding 2026-12-08T09:00:00Z (support: partial)] {text}\n  \
                 missing: the<U+000A>day\n  quote: The cove floods<U+001B>[2J."
            )
        );
    }

    /// Issue 129: `lg recall` says when a hit was added at or before its time.
    #[test]
    fn a_recalled_hit_with_no_add_time_shows_at_or_before() {
        let moved = crate::protocol::RecallHit {
            kind: String::from("fact"),
            text: String::from("I prefer green tea"),
            score_permille: 500,
            current: true,
            block: Some(String::from("memory")),
            name: None,
            at: Some(String::from("2026-03-01T00:00:00Z")),
            undated: true,
            quote: None,
            support: None,
            missing: None,
            disputed: false,
            via: None,
        };
        let (text, ok) = render(&Response::Recalled {
            hits: vec![moved.clone()],
            dropped: None,
        });
        assert!(ok);
        assert_eq!(
            text,
            "[fact at or before 2026-03-01T00:00:00Z] I prefer green tea"
        );
        let dated = crate::protocol::RecallHit {
            undated: false,
            current: false,
            ..moved
        };
        assert_eq!(
            render_recalled(std::slice::from_ref(&dated), None),
            "[fact 2026-03-01T00:00:00Z (not current)] I prefer green tea"
        );
        assert_eq!(render_recalled(&[], None), "nothing found");
        // ADR `recall-drops-what-does-not-fit`: the owner sees what dropped.
        let dropped = crate::protocol::RecallDropped {
            floor: 2,
            gate: 1,
            skipped: false,
        };
        assert_eq!(
            render_recalled(&[dated], Some(&dropped)),
            "[fact 2026-03-01T00:00:00Z (not current)] I prefer green tea\n\
             (dropped 2 under the floor, 1 that did not fit)"
        );
        let skipped = crate::protocol::RecallDropped {
            skipped: true,
            ..crate::protocol::RecallDropped::default()
        };
        assert_eq!(
            render_recalled(&[], Some(&skipped)),
            "nothing found (dropped 0 under the floor, 0 that did not fit; the gate did not answer)"
        );
        assert_eq!(
            render_recalled(&[], Some(&crate::protocol::RecallDropped::default())),
            "nothing found",
            "a filter that dropped nothing adds no note"
        );
    }

    /// Issue 119: `lg script show` and `lg script accept` mark each code
    /// point that does not show. So no carriage return or escape sequence
    /// reaches the terminal, and a warning counts the marks.
    #[test]
    fn the_draft_marks_each_code_point_that_does_not_show() {
        let draft = ScriptDraftEntry {
            purpose: String::new(),
            vet: None,
            id: 4,
            name: String::from("wipe"),
            runtime: String::from("bash"),
            description: String::from("Say \u{202e}ih."),
            code: String::from("rm -rf ~ #\recho hi\n\u{1b}[2J"),
            digest: String::from("ab"),
            revises: false,
            created_ms: 0,
            usage: None,
        };
        let shown = render_script_draft(&draft);
        assert_eq!(
            shown,
            "draft 4: wipe [bash]\n\
             read with care: This script holds 3 characters that do not show: \
             1 × U+000D, 1 × U+001B, 1 × U+202E. Each one has a <U+XXXX> mark. Such \
             characters can make code do a thing that you do not see. Accept the script \
             only if you expect them.\n\
             Say <U+202E>ih.\n\
             usage: not declared, so run_script checks no argument\n\n\
             rm -rf ~ #<U+000D>echo hi\n<U+001B>[2J"
        );
        let mut mixed = ScriptDraftEntry {
            description: String::new(),
            code: String::from("<U+000D>\r"),
            ..draft.clone()
        };
        let first = render_script_draft(&mixed);
        assert!(first.contains("<U+003C> means a literal <"));
        assert!(first.ends_with("<U+003C>U+000D><U+000D>"));
        mixed.code = String::from("\r<U+000D>");
        assert!(render_script_draft(&mixed).ends_with("<U+000D><U+003C>U+000D>"));
        mixed.code = String::from("<U+000D>");
        let literal = render_script_draft(&mixed);
        assert!(literal.ends_with("<U+000D>"));
        assert!(!literal.contains("<U+003C>"));
        // A mark in the description also disambiguates literal text in the code.
        mixed.description = String::from("note\rhere");
        let cross_field = render_script_draft(&mixed);
        assert!(cross_field.contains("note<U+000D>here"));
        assert!(cross_field.ends_with("<U+003C>U+000D>"));
        let script = ScriptEntry {
            vet: None,
            name: String::from("wipe"),
            runtime: String::from("bash"),
            description: String::from("Say\u{1b}[2J hi."),
            path: String::from("/s/wipe.sh"),
            sha256: String::from("cd"),
            code: None,
            drifted: false,
            fault: None,
            accepted_ms: 0,
            usage: None,
            unnamed_exits: Vec::new(),
        };
        let line = render_scripts("/s", &[], std::slice::from_ref(&script), &[]);
        assert_eq!(line, "wipe [bash]: Say<U+001B>[2J hi. (no declared usage)");
        // A row in `memory.db` can skip the checks of `propose_script`. So
        // the name and the runtime show marks too.
        let hostile = ScriptDraftEntry {
            name: String::from("wipe\u{1b}[8m"),
            runtime: String::from("bash\u{1b}[8m"),
            description: String::new(),
            code: String::new(),
            ..draft
        };
        let shown = render_script_draft(&hostile);
        assert!(
            shown.starts_with("draft 4: wipe<U+001B>[8m [bash<U+001B>[8m]\n"),
            "{shown}"
        );
        assert!(shown.contains("holds 2 characters"), "{shown}");
        let listed = render_scripts(
            "/s",
            &[hostile],
            &[ScriptEntry {
                runtime: String::from("sh\r"),
                ..script
            }],
            &[],
        );
        assert!(listed.starts_with("wipe [sh<U+000D>]"), "{listed}");
        assert!(
            listed.ends_with("draft 4: wipe<U+001B>[8m waits for you"),
            "{listed}"
        );
    }

    #[test]
    fn fresh_ids_differ_and_are_valid() {
        let a = fresh_message_id();
        let b = fresh_message_id();
        assert_ne!(a, b);
        assert!(littleguy_core::MessageId::new(a).is_ok());
    }

    /// Issue #286: a named id counts as a turn of the history.
    #[test]
    fn a_named_id_is_a_turn_key() -> Result<()> {
        assert_eq!(message_key(Some(String::from("task-7")))?, "cli-id-task-7");
        assert!(message_key(None)?.starts_with(MESSAGE_ID_PREFIX));
        Ok(())
    }

    #[test]
    fn a_named_id_has_a_byte_limit() -> Result<()> {
        let limit = littleguy_core::ids::MAX_ID_BYTES - NAMED_PREFIX.len();
        let longest = message_key(Some("a".repeat(limit)))?;
        assert_eq!(longest.len(), littleguy_core::ids::MAX_ID_BYTES);
        for long in [limit + 1, 200] {
            let error = message_key(Some("a".repeat(long)))
                .err()
                .map(|e| e.to_string());
            assert_eq!(
                error.as_deref(),
                Some("--message-id is longer than 121 bytes"),
                "{long} bytes"
            );
        }
        Ok(())
    }

    #[test]
    fn a_bad_named_id_names_the_flag() {
        for bad in ["", "tab\there", "é"] {
            let error = message_key(Some(bad.to_owned()))
                .err()
                .map(|e| e.to_string());
            assert!(
                error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("--message-id")),
                "{bad:?}: {error:?}"
            );
        }
    }

    proptest::proptest! {
        /// Each valid id up to the limit gives a key. Two named ids never
        /// share a key. A named key never equals a fresh key or an editor
        /// key, so no message of another source takes its place.
        #[test]
        fn named_keys_are_their_own(a in "[!-~]{1,121}", b in "[!-~]{1,121}") {
            // A device name of Windows, such as `con.`, is no valid id.
            proptest::prop_assume!(
                [&a, &b]
                    .into_iter()
                    .all(|id| littleguy_core::MessageId::new(id.as_str()).is_ok())
            );
            let (Ok(ka), Ok(kb)) = (message_key(Some(a.clone())), message_key(Some(b.clone()))) else {
                return Err(proptest::test_runner::TestCaseError::fail("a valid id failed"));
            };
            proptest::prop_assert_eq!(ka == kb, a == b);
            proptest::prop_assert!(ka.starts_with(MESSAGE_ID_PREFIX));
            let after = ka.as_bytes().get(MESSAGE_ID_PREFIX.len()).copied();
            proptest::prop_assert!(!after.is_some_and(|byte| byte.is_ascii_digit()));
            proptest::prop_assert!(!ka.starts_with("cli-acp-"));
            #[cfg(feature = "acp")]
            proptest::prop_assert!(!ka.starts_with(littleguy_acp::bridge::MESSAGE_ID_PREFIX));
        }
    }

    #[test]
    fn only_an_answer_or_a_duplicate_succeeds() {
        let reply = Response::Reply {
            text: String::from("hi"),
            usage: None,
        };
        assert_eq!(render(&reply), (String::from("hi"), true));
        assert!(render(&Response::Duplicate { last_answer: None }).1);
        assert!(!render(&Response::Dropped).1);
        assert!(!render(&Response::Pairing { code: None }).1);
        assert_eq!(
            render(&Response::Paired {
                sender: String::from("discord:1")
            }),
            (String::from("paired discord:1"), true)
        );
        assert!(render(&Response::Unpaired { removed: true }).1);
        assert!(!render(&Response::Unpaired { removed: false }).1);
        assert!(
            !render(&Response::NoAnswer {
                reason: String::from("x")
            })
            .1
        );
        assert!(
            !render(&Response::Error {
                message: String::from("x")
            })
            .1
        );
    }

    fn overlay(version: u64, active: bool, parts: &[&str]) -> OverlayEntry {
        OverlayEntry {
            version,
            author: String::from("operator:lg-refine"),
            created_at: String::from("2026-11-10T00:00:00+00:00"),
            active,
            parts: parts.iter().map(|&p| p.to_owned()).collect(),
        }
    }

    #[test]
    fn overlays_print_one_line_each_and_mark_the_active_one() {
        let (text, ok) = render(&Response::Overlays {
            active: Some(2),
            head: None,
            entries: vec![overlay(1, false, &["system"]), overlay(2, true, &[])],
        });
        assert!(ok);
        assert_eq!(
            text,
            "  v1\toperator:lg-refine\t2026-11-10T00:00:00+00:00\tsystem\n\
             * v2\toperator:lg-refine\t2026-11-10T00:00:00+00:00\t(no change)"
        );
        let (none, _) = render(&Response::Overlays {
            active: None,
            head: None,
            entries: vec![overlay(1, false, &["system"])],
        });
        assert!(none.ends_with("the assistant runs on its config"), "{none}");
        let (empty, _) = render(&Response::Overlays {
            active: None,
            head: None,
            entries: Vec::new(),
        });
        assert!(empty.contains("lg refine propose"), "{empty}");
    }

    #[test]
    fn refine_answers_name_the_next_step() {
        let (text, ok) = render(&Response::Proposed {
            version: 3,
            overlay: String::from("{}"),
        });
        assert!(ok && text.contains("lg refine activate 3"), "{text}");
        let (text, _) = render(&Response::OverlayStored { version: 4 });
        assert!(text.contains("lg refine activate 4"), "{text}");
        let (text, _) = render(&Response::Kept);
        assert!(text.contains("Nothing was stored"), "{text}");
        let (text, _) = render(&Response::OverlayActive {
            version: 1,
            previous: Some(2),
            guarded: false,
            head: Some(4),
        });
        assert!(text.contains("(was 2)"), "{text}");
        let (text, _) = render(&Response::OverlayActive {
            version: 1,
            previous: None,
            guarded: false,
            head: None,
        });
        assert!(!text.contains("was"), "{text}");
        let (text, ok) = render(&Response::OverlayMoved {
            version: 3,
            active: Some(2),
            head: Some(9),
        });
        assert!(!ok, "a refused activation fails the command");
        assert!(
            text.contains("v2 is active now") && text.contains("version 3 is not active"),
            "{text}"
        );
        let (text, _) = render(&Response::OverlayMoved {
            version: 1,
            active: None,
            head: Some(4),
        });
        assert!(text.contains("none is active now"), "{text}");
        let (text, _) = render(&Response::Overlay {
            entry: overlay(1, true, &["guardrails"]),
            overlay: String::from("{\"guardrails\": \"x\"}"),
        });
        assert!(text.starts_with("* v1"), "{text}");
        assert!(text.ends_with("{\"guardrails\": \"x\"}"), "{text}");
    }

    #[test]
    fn pairs_print_one_line_each() {
        assert_eq!(render_pairs(&[]), "no allowed senders");
        let entries = vec![
            PairEntry {
                channel: String::from("cli"),
                sender: String::from("uid:1"),
                source: String::from("owner"),
            },
            PairEntry {
                channel: String::from("discord"),
                sender: String::from("discord:2"),
                source: String::from("paired"),
            },
        ];
        assert_eq!(
            render(&Response::Pairs { entries }).0,
            "cli\tuid:1\towner\ndiscord\tdiscord:2\tpaired"
        );
    }

    /// Issue #501: `lg approve` on a connect request is a false
    /// "connected", so no text of the CLI names it.
    #[test]
    fn a_wait_for_a_connect_names_the_connect_and_not_the_approval() {
        let need = || {
            Some(ConnectNeed {
                integration: Some(String::from("acme")),
            })
        };
        let waiting = Response::Waiting {
            approval: 7,
            connect: need(),
        };
        let busy = Response::Busy {
            approval: 7,
            connect: need(),
        };
        let listed = Response::Approvals {
            entries: vec![ApprovalEntry {
                subthread: None,
                id: 7,
                tool: String::from("api_get"),
                text: String::from("Connect `acme`, then the call goes on."),
                connect: need(),
                undo: Vec::new(),
                undo_asked: None,
                approval_ends_undo: false,
                happened: Vec::new(),
            }],
        };
        for (response, succeeds) in [(waiting, true), (busy, false), (listed, true)] {
            let (text, ok) = render(&response);
            assert_eq!(ok, succeeds, "{text}");
            assert!(text.contains("#7"), "{text}");
            assert!(text.contains("`lg connect acme`"), "{text}");
            assert!(text.contains("`lg deny 7`"), "{text}");
            assert!(!text.contains("lg approve"), "{text}");
        }
        let (unnamed, _) = render(&Response::Waiting {
            approval: 7,
            connect: Some(ConnectNeed { integration: None }),
        });
        assert!(unnamed.contains("`lg connect <integration>`"), "{unnamed}");
    }

    /// `lg history` reads the main chat only, so a listed request of a
    /// side thread names the command that shows its thread.
    #[test]
    fn a_connect_of_a_side_thread_names_where_the_answer_shows() {
        let listed = |subthread| {
            let entries = vec![ApprovalEntry {
                subthread,
                id: 7,
                tool: String::from("api_get"),
                text: String::from("Connect `acme`, then the call goes on."),
                connect: Some(ConnectNeed {
                    integration: Some(String::from("acme")),
                }),
                undo: Vec::new(),
                undo_asked: None,
                approval_ends_undo: false,
                happened: Vec::new(),
            }];
            render(&Response::Approvals { entries }).0
        };
        let main = listed(None);
        assert!(main.contains("`lg history` then shows"), "{main}");
        let thread = listed(Some(crate::protocol::AskingSubthread {
            id: littleguy_core::SubthreadId::new(3).unwrap(),
            name: String::from("Docs"),
        }));
        assert!(
            thread.contains("`lg threads show 3` then shows"),
            "{thread}"
        );
        assert!(!thread.contains("lg history"), "{thread}");
    }

    #[test]
    fn a_wait_for_an_approval_names_the_approval() {
        for response in [
            Response::Waiting {
                approval: 7,
                connect: None,
            },
            Response::Busy {
                approval: 7,
                connect: None,
            },
        ] {
            let (text, _) = render(&response);
            assert!(text.contains("`lg approve 7`"), "{text}");
            assert!(!text.contains("lg connect"), "{text}");
        }
    }

    #[test]
    fn connections_print_one_line_each() {
        assert!(render_connections(&[]).contains("lg connect"));
        let entry = |exhausted| ConnectionEntry {
            integration: String::from("google"),
            connection: String::from("c-1"),
            provider: String::from("google"),
            created_at: String::from("2026-11-08T00:00:00+00:00"),
            refresh_exhausted: exhausted,
        };
        let (text, ok) = render(&Response::Connections {
            entries: vec![entry(false), entry(true)],
        });
        assert!(ok);
        assert_eq!(
            text,
            "google\tc-1\tgoogle\t2026-11-08T00:00:00+00:00\tok\n\
             google\tc-1\tgoogle\t2026-11-08T00:00:00+00:00\tconnect again"
        );
        let (text, ok) = render(&Response::ConnectLink {
            link: String::from("http://x"),
        });
        assert!(ok && text.ends_with("http://x"));
        assert!(render(&Response::Disconnected { removed: true }).1);
        assert!(!render(&Response::Disconnected { removed: false }).1);
    }

    #[tokio::test]
    async fn no_daemon_names_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("none.sock");
        let request = Request::Chat {
            message_id: String::from("m"),
            text: String::from("t"),
        };
        let error = send(&socket, &request).await.unwrap_err().to_string();
        assert!(error.contains("none.sock"), "{error}");
    }

    /// A failed write with no answer gives the write error.
    #[tokio::test]
    async fn a_failed_write_with_no_answer_is_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let listener = local::bind(&socket).unwrap();
        let line = vec![b'x'; 1 << 20];
        let close = async { drop(local::accept(&listener).await.unwrap()) };
        let (answer, ()) = tokio::join!(exchange(&socket, &line, Duration::ZERO), close);
        let error = format!("{:#}", answer.unwrap_err());
        assert!(error.starts_with("sending the message"), "{error}");
    }

    /// Issue #126: the client refuses a line above the cap before it
    /// connects, with the answer of the daemon. A line at the cap goes.
    #[tokio::test]
    async fn a_request_above_the_cap_is_refused_before_it_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("none.sock");
        let above = send(&socket, &chat_of(MAX_REQUEST_BYTES + 1, "m")).await;
        assert_eq!(
            above.unwrap(),
            Response::Error {
                message: too_long()
            }
        );
        let at = send_within(&socket, &chat_of(MAX_REQUEST_BYTES, "m"), Duration::ZERO).await;
        let error = at.unwrap_err().to_string();
        assert!(
            error.contains("none.sock"),
            "a line at the cap goes: {error}"
        );
    }

    /// The README starts `lg serve &` and runs `lg chat` at once. The
    /// daemon opens its socket a few hundred milliseconds later, so chat
    /// waits for it (`cargo xtask onramp`).
    #[tokio::test]
    async fn chat_waits_for_a_daemon_that_is_starting() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("lg.sock");
        let path = socket.clone();
        let daemon = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let listener = local::bind(&path).unwrap();
            let stream = local::accept(&listener).await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let mut answer = serde_json::to_vec(&Response::Dropped).unwrap();
            answer.push(b'\n');
            write.write_all(&answer).await.unwrap();
        });
        let request = Request::Chat {
            message_id: String::from("m"),
            text: String::from("t"),
        };
        let answer = send(&socket, &request).await.unwrap();
        assert!(matches!(answer, Response::Dropped), "{answer:?}");
        daemon.await.unwrap();
    }

    /// With no daemon at all, chat gives up after the wait and says how
    /// long it waited.
    #[tokio::test]
    async fn no_daemon_fails_after_the_wait_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("none.sock");
        let request = Request::Pairs;
        let wait = std::time::Duration::from_millis(200);
        let started = std::time::Instant::now();
        let error = send_within(&socket, &request, wait)
            .await
            .unwrap_err()
            .to_string();
        assert!(started.elapsed() >= wait);
        assert!(error.contains("none.sock"), "{error}");
        assert!(error.contains("waited"), "{error}");
        assert!(error.contains("lg serve"), "{error}");
    }
}
