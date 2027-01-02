//! What a side thread tells the main chat at the end of its turn (ADR
//! `a-littleguy-has-side-threads`).
//!
//! The report is a wake that is due now. So it waits on disk while the main
//! chat is busy, and a restart keeps it. The note holds the start of the
//! answer, and `read_thread` gives the rest. The report of a thread that
//! holds text from outside has no answer in it.

use anyhow::Result;
use autumn_harvest_agent::{AgentState, AgentStop};
use littleguy_core::SubthreadId;
use littleguy_core::early_stop::{EarlyStop, Next, ended, next};
use littleguy_stores::SqliteStores;
use littleguy_stores::subthreads::TurnEnd;

use super::super::Daemon;
use super::{Threads, entry_of};

/// The most characters of the answer in a report.
const ANSWER_CHARS: usize = 1_500;

/// The most file names in a report.
const FILE_NAMES: usize = 20;

/// The paths `paths` in one line, cut at [`FILE_NAMES`].
fn listed(paths: &[String]) -> String {
    let shown = paths.iter().take(FILE_NAMES).cloned();
    let line = shown.collect::<Vec<_>>().join(", ");
    match paths.len().saturating_sub(FILE_NAMES) {
        0 => line,
        more => format!("{line} and {more} more"),
    }
}

/// The engine keeps the error of the last failed op even after success.
pub(super) fn failure_at(state: &AgentState, before: Option<u64>) -> Option<&str> {
    let before = before?;
    (state.failures > before).then(|| state.last_error.as_deref().unwrap_or("the op failed"))
}

/// How the last op at `state` ended, when it did not fail.
pub(super) fn end_at(state: &AgentState) -> TurnEnd<'static> {
    let answer = state.last_answer.as_deref().unwrap_or_default();
    let next = next(ended(state.last_stop, answer));
    if next == Next::Nothing {
        return TurnEnd::Answered;
    }
    let reason = state
        .last_stop
        .filter(|stop| !matches!(stop, AgentStop::Completed))
        .map_or_else(
            || String::from(super::super::NO_TEXT),
            super::super::stopped_early,
        );
    // The page has a button, and not every thread can go on.
    let reason = reason.strip_suffix(super::super::GO_ON).unwrap_or(&reason);
    TurnEnd::Early(EarlyStop {
        reason: reason.to_owned(),
        goes_on: next == Next::GoOn,
    })
}

/// The answer of the last op at `state`, or why there is none.
fn answer_at(state: &AgentState, error: Option<&str>) -> String {
    if let Some(error) = error {
        return format!("It failed: {error}");
    }
    let stop = state
        .last_stop
        .filter(|stop| !matches!(stop, AgentStop::Completed));
    if let Some(stop) = stop {
        return format!("It stopped early: {}.", super::super::stopped_early(stop));
    }
    let answer = state.last_answer.as_deref().unwrap_or_default().trim();
    if answer.is_empty() {
        return String::from("It gave no answer.");
    }
    let mut chars = answer.chars();
    let start: String = chars.by_ref().take(ANSWER_CHARS).collect();
    let more = if chars.next().is_some() { "…" } else { "" };
    format!("Its answer: {start}{more}")
}

/// The note of the report of the thread `name`, whose number is `id`.
///
/// `marked` says that the thread holds text that the owner did not write.
/// A wake marks no chat, so the note then holds no word of the thread. A
/// call of `read_thread` marks the main chat before it reads one.
fn note(
    id: SubthreadId,
    name: &str,
    state: &AgentState,
    error: Option<&str>,
    changed: &[String],
    marked: bool,
) -> String {
    if marked && error.is_some() {
        return format!(
            "Your side thread {id} ({name}) failed. It holds text from outside, so read the error with read_thread."
        );
    }
    if marked {
        return format!(
            "Your side thread {id} ({name}) ended its turn. It holds text from outside, so read \
             its answer with read_thread. Then go on with the job that it was for, and tell the \
             owner what matters."
        );
    }
    let files = if changed.is_empty() {
        String::new()
    } else {
        format!(
            " It changed files: {}. The files stay in the thread. Use take_thread_files on \
             this wake only if [permissions] unattended includes \"workspace\". Otherwise, wait \
             until the owner writes again.",
            listed(changed)
        )
    };
    format!(
        "Your side thread {id} ({name}) ended its turn.{files} read_thread shows all of it. Go on \
         with the job that it was for, and tell the owner what matters. {}",
        answer_at(state, error)
    )
}

impl Threads {
    /// Books the report of the thread `id`, when its turn owes one.
    ///
    /// # Errors
    ///
    /// Returns an error when the thread cannot be read, or no wake can be
    /// booked now.
    pub(super) async fn report(
        &self,
        daemon: &mut Daemon,
        stores: &SqliteStores,
        id: SubthreadId,
    ) -> Result<()> {
        let Some(turn) = stores.turn_of(id)?.filter(|turn| turn.owes) else {
            return Ok(());
        };
        let agent = daemon.assistant().clone();
        let state = daemon.op_state(&agent).await?;
        if let (Some(thread), Some(state)) = (stores.subthread(id)?, state) {
            // A merge reads the files again, so a failure here only hides
            // their names.
            let changed = match self.sides(id, "").await {
                Ok(sides) => sides.changed(),
                Err(error) => {
                    tracing::debug!(%id, error = %format!("{error:#}"), "the files were not read");
                    Vec::new()
                }
            };
            let marks = daemon.kit.untrusted.marks();
            let marked = marks.outside || marks.colleague;
            let error = failure_at(&state, turn.failures_before);
            let text = note(
                id,
                &entry_of(&thread).name(),
                &state,
                error,
                &changed,
                marked,
            );
            let key = format!("thread:{}:{}", thread.folder(), state.segments);
            daemon.tell_main(stores, &key, &text)?;
        }
        Ok(stores.reported(id)?)
    }
}

impl Daemon {
    /// Books the report `text` as a wake of the main chat that is due now.
    /// With `[tools] plans` off there are no wakes, and the main chat reads
    /// its threads itself.
    ///
    /// # Errors
    ///
    /// Returns an error when the list of wakes is full or the store fails.
    #[cfg(feature = "followups")]
    fn tell_main(&self, stores: &SqliteStores, key: &str, text: &str) -> Result<()> {
        if self.kit.config.tools.plans {
            self.book_due_wake(stores, key, text)?;
        }
        Ok(())
    }

    /// A build without follow-ups keeps no wakes.
    #[cfg(not(feature = "followups"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the build with follow-ups books a wake"
    )]
    const fn tell_main(&self, _: &SqliteStores, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(answer: &str, stop: AgentStop) -> AgentState {
        let mut state = AgentState::default();
        state.last_answer = Some(answer.to_owned());
        state.last_stop = Some(stop);
        state
    }

    #[test]
    fn a_report_names_the_thread_its_files_and_its_answer() {
        let id = SubthreadId::new(3).unwrap();
        let paths: Vec<String> = (0..25).map(|n| format!("f{n:02}")).collect();
        let done = state(&"é".repeat(ANSWER_CHARS + 1), AgentStop::Completed);
        let text = note(id, "Docs", &done, None, &paths, false);
        assert!(text.contains("side thread #3 (Docs)"), "{text}");
        assert!(text.contains("f19 and 5 more"), "{text}");
        assert!(text.contains("only if [permissions] unattended"), "{text}");
        assert!(text.contains("until the owner writes again"), "{text}");
        assert!(text.ends_with("é…"), "{text}");
        let plain = note(
            id,
            "Docs",
            &state("done", AgentStop::Completed),
            None,
            &[],
            false,
        );
        assert!(plain.ends_with("Its answer: done"), "{plain}");
        assert!(!plain.contains("take_thread_files"), "{plain}");
        let marked = note(id, "Docs", &done, None, &paths, true);
        assert!(marked.contains("read_thread"), "{marked}");
        assert!(!marked.contains('é') && !marked.contains("f01"), "{marked}");
    }

    #[test]
    fn a_turn_with_no_whole_answer_says_why_and_whether_it_goes_on() {
        let end = |answer, stop| end_at(&state(answer, stop));
        assert_eq!(end("done", AgentStop::Completed), TurnEnd::Answered);
        assert_eq!(end("", AgentStop::Interrupted), TurnEnd::Answered);
        for (answer, stop, words, on) in [
            (
                "half",
                AgentStop::StepsExhausted,
                "that one message gets",
                true,
            ),
            ("", AgentStop::Completed, "without an answer", true),
            ("", AgentStop::LoopDetected, "the same tool calls", false),
        ] {
            let TurnEnd::Early(early) = end(answer, stop) else {
                panic!("{stop:?} is an early stop");
            };
            assert!(early.reason.ends_with(words), "{early:?}");
            assert_eq!(early.goes_on, on, "{early:?}");
        }
    }

    #[test]
    fn a_report_says_why_there_is_no_answer() {
        let cut = answer_at(&state("half", AgentStop::StepsExhausted), None);
        assert!(cut.starts_with("It stopped early"), "{cut}");
        let mut failed = AgentState::default();
        failed.failures = 1;
        failed.last_error = Some(String::from("no model"));
        let error = failure_at(&failed, Some(0));
        assert_eq!(answer_at(&failed, error), "It failed: no model");
        assert_eq!(
            answer_at(&failed, failure_at(&failed, Some(1))),
            "It gave no answer."
        );
        let marked = note(
            SubthreadId::new(1).unwrap(),
            "Job",
            &failed,
            error,
            &[],
            true,
        );
        assert!(
            marked.contains("failed") && !marked.contains("no model"),
            "{marked}"
        );
    }
}
