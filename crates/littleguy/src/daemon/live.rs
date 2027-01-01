//! The text of an answer while the model writes it.
//!
//! The harness sends each piece of model text to a [`LiveSink`]. A drive
//! can run more than the op of a message: a tick that comes due during the
//! op runs right after it, in the same drive. So [`Live`] marks the message
//! of the drive and the run id of its op, and it forwards only the pieces of
//! that run to the one reader that watches the message. Any other piece goes
//! nowhere. Nothing here is durable: the answer that the daemon returns is
//! still the answer that counts.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use autumn_harvest_agent::{LiveEvent, LiveSink};
use littleguy_core::{MessageId, OpRunId};
use tokio::sync::mpsc;

use crate::protocol::Response;
use crate::ticks::starts;

/// How many pieces wait for a slow reader. The harness joins small deltas,
/// so this holds many seconds of text. A piece that does not fit is
/// dropped, and the final answer puts the whole text back.
pub const LIVE_PIECES: usize = 256;

/// Why a tool call of a stopped op fails, and why each of its editor calls
/// ends. The model reads it, so it says what to do next.
pub const STOPPED: &str = "The owner stopped this op. Call no more tools. \
                           End the turn with one short line.";

/// One piece of a live answer, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// A model call starts. The text of an earlier call of the turn goes.
    Restart,
    /// Text that the model wrote.
    Text(String),
    /// A tool call starts or ends. Only a reader that asks for tool pieces
    /// gets one (ADR `the-chat-says-what-it-does`).
    Tool(ToolPiece),
    /// The op asks the editor to read or write its files. Only a reader
    /// with an editor folder gets one.
    #[cfg(feature = "acp")]
    EditorCall(crate::protocol::EditorCall),
    /// The answer of the daemon. It is the last piece.
    Answer(Response),
}

/// A tool call of the watched run.
pub type ToolPiece = crate::protocol::ToolPiece;

/// How much of each tool call a reader gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Calls {
    /// Nothing.
    Hidden,
    /// What it does and how it ends. A chat page shows no argument and no
    /// result, so neither one goes on the wire.
    Brief,
    /// Its arguments and its result too. Only an editor gets them.
    #[cfg(feature = "acp")]
    Whole,
}

/// One reader of live pieces.
#[derive(Debug)]
struct Reader {
    pieces: mpsc::Sender<Piece>,
    /// How much of each [`Piece::Tool`] the reader takes.
    calls: Calls,
    /// The folder that the editor of the reader lends to the op.
    #[cfg(feature = "acp")]
    editor: Option<crate::protocol::EditorFolder>,
}

/// The readers of live answers, keyed by message id.
#[derive(Debug, Default)]
pub struct Live {
    taps: Mutex<Taps>,
    /// The editor calls that wait for their answer, by call id.
    #[cfg(feature = "acp")]
    calls: Mutex<HashMap<String, tokio::sync::oneshot::Sender<crate::protocol::EditorAnswer>>>,
    /// The editor calls so far, for their ids.
    #[cfg(feature = "acp")]
    made: std::sync::atomic::AtomicU64,
    /// The tool calls that run now, watched or not.
    #[cfg(feature = "thread-steps")]
    steps: Mutex<littleguy_core::steps::Steps>,
    /// What each run did, for the tick log (ADR 0028).
    #[cfg(feature = "self-debug")]
    traces: std::sync::Arc<crate::trace::Traces>,
}

#[derive(Debug, Default)]
struct Taps {
    /// The reader of each watched message.
    readers: HashMap<String, Reader>,
    /// The message of the drive that runs now.
    current: Option<String>,
    /// Which run is the op of that message.
    run: Run,
    /// The owner stopped the op of that message.
    #[cfg(feature = "acp")]
    stopped: bool,
    /// The op of the assistant that runs now, whatever started it.
    op: Option<Op>,
    /// The run of the op that the owner stopped by its run id.
    halted: Option<OpRunId>,
}

/// An op of the assistant that runs: a message, a heartbeat, a wake, or
/// work that goes on after a decision (ADR `the-owner-stops-any-op`).
#[derive(Debug)]
struct Op {
    /// Its run id.
    run: OpRunId,
    /// When its first model call or tool call of this drive started, in
    /// epoch milliseconds.
    since_ms: i64,
}

/// Which run is the op of the current message.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum Run {
    /// Not known yet: no piece goes out.
    #[default]
    Unknown,
    /// The first run that writes, when the assistant had no run before.
    First,
    /// This run id.
    Id(String),
}

impl Live {
    fn taps(&self) -> MutexGuard<'_, Taps> {
        // A panic while the lock is held leaves a map that is still whole.
        self.taps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends the live text of `message_id` to `reader`. With `tools`, the
    /// reader also learns what each tool call does (ADR
    /// `the-chat-says-what-it-does`).
    pub fn watch(&self, message_id: &str, reader: mpsc::Sender<Piece>, tools: bool) {
        let reader = Reader {
            pieces: reader,
            calls: if tools { Calls::Brief } else { Calls::Hidden },
            #[cfg(feature = "acp")]
            editor: None,
        };
        self.taps().readers.insert(message_id.to_owned(), reader);
    }

    /// Sends the live text and the tool calls of `message_id` to `reader`.
    /// With `editor`, the editor tools of the op reach that folder through
    /// the reader.
    #[cfg(feature = "acp")]
    pub fn watch_tools(
        &self,
        message_id: &str,
        reader: mpsc::Sender<Piece>,
        editor: Option<crate::protocol::EditorFolder>,
    ) {
        let reader = Reader {
            pieces: reader,
            calls: Calls::Whole,
            editor,
        };
        self.taps().readers.insert(message_id.to_owned(), reader);
    }

    /// The reader of the current message, when `run_id` is the run of its
    /// op. The first run that writes becomes that run when it is not known
    /// yet.
    fn reader_of(&self, run_id: &str) -> Option<(mpsc::Sender<Piece>, Calls)> {
        self.with_reader(run_id, |reader| Some((reader.pieces.clone(), reader.calls)))
    }

    /// `f` of the reader of the current message, when `run_id` is the run
    /// of its op.
    fn with_reader<T>(&self, run_id: &str, f: impl FnOnce(&Reader) -> Option<T>) -> Option<T> {
        let mut taps = self.taps();
        if taps.run == Run::First {
            taps.run = Run::Id(run_id.to_owned());
            #[cfg(feature = "self-debug")]
            self.traces.person(run_id);
        }
        let ours = taps.run == Run::Id(run_id.to_owned());
        taps.current
            .as_ref()
            .filter(|_| ours)
            .and_then(|current| taps.readers.get(current))
            .and_then(f)
    }

    /// The folder of the editor of the op of `run_id`, and its reader.
    /// `None` outside the op of an editor message that lends a folder.
    #[cfg(feature = "acp")]
    pub fn editor(
        &self,
        run_id: &str,
    ) -> Option<(crate::protocol::EditorFolder, mpsc::Sender<Piece>)> {
        self.with_reader(run_id, |reader| {
            reader
                .editor
                .clone()
                .map(|folder| (folder, reader.pieces.clone()))
        })
    }

    /// Whether an editor sent the message of the op of `run_id`. This is
    /// also true for an editor that lends no folder. Only an editor reader
    /// takes whole tool pieces.
    #[cfg(feature = "acp")]
    pub fn sent_by_editor(&self, run_id: &str) -> bool {
        self.with_reader(run_id, |reader| {
            (reader.calls == Calls::Whole).then_some(())
        })
        .is_some()
    }

    /// A new editor call id, and the receiver of its answer.
    #[cfg(feature = "acp")]
    pub fn ask(
        &self,
    ) -> (
        String,
        tokio::sync::oneshot::Receiver<crate::protocol::EditorAnswer>,
    ) {
        let n = self.made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let call = format!("e-{n}");
        let (tx, rx) = tokio::sync::oneshot::channel();
        // The stop sets its mark and drains the calls under the taps lock,
        // so a call either sees the mark or is drained.
        let taps = self.taps();
        if taps.stopped {
            let _ = tx.send(crate::protocol::EditorAnswer::Failed {
                message: String::from(STOPPED),
            });
        } else {
            self.calls().insert(call.clone(), tx);
        }
        drop(taps);
        (call, rx)
    }

    /// Gives `answer` to the editor call `call`. Returns whether a call
    /// waited for it.
    #[cfg(feature = "acp")]
    pub fn answer(&self, call: &str, answer: crate::protocol::EditorAnswer) -> bool {
        self.calls()
            .remove(call)
            .is_some_and(|waiting| waiting.send(answer).is_ok())
    }

    /// Stops waiting for the answer of `call`.
    #[cfg(feature = "acp")]
    pub fn drop_call(&self, call: &str) {
        self.calls().remove(call);
    }

    #[cfg(feature = "acp")]
    fn calls(
        &self,
    ) -> MutexGuard<'_, HashMap<String, tokio::sync::oneshot::Sender<crate::protocol::EditorAnswer>>>
    {
        // A panic while the lock is held leaves a map that is still whole.
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops the op of `message_id`, when it is the message of the drive
    /// that runs now. Each editor call that waits ends at once, because
    /// the editor of the op no longer listens. Returns whether the op ran.
    #[cfg(feature = "acp")]
    pub fn stop(&self, message_id: &str) -> bool {
        let mut taps = self.taps();
        if taps.current.as_deref() != Some(message_id) {
            return false;
        }
        self.end_calls(&mut taps);
        drop(taps);
        true
    }

    /// Marks the op of the current message as stopped, and ends each
    /// editor call that waits. Only the op of the drive makes editor
    /// calls, so each one is its. The caller holds the lock of `taps`, so
    /// no call slips in after the drain.
    #[cfg(feature = "acp")]
    fn end_calls(&self, taps: &mut Taps) {
        taps.stopped = true;
        for (_, call) in self.calls().drain() {
            let _ = call.send(crate::protocol::EditorAnswer::Failed {
                message: String::from(STOPPED),
            });
        }
    }

    /// Notes that `run_id` calls the model or a tool. An approved tool call
    /// runs before the next model call. A child run is a part of the op that
    /// started it, and it can go on first after a decision.
    pub(crate) fn works(&self, run_id: &str) {
        // The engine makes each run id, so a bad one does not occur.
        let Ok(run) = OpRunId::of(run_id) else {
            return;
        };
        let mut taps = self.taps();
        if taps.op.as_ref().is_none_or(|op| op.run != run) {
            taps.op = Some(Op {
                run,
                since_ms: jiff::Timestamp::now().as_millisecond(),
            });
        }
    }

    /// The op that runs now, whatever started it. `None` while the
    /// assistant rests or waits for a decision.
    pub fn running(&self) -> Option<crate::protocol::RunningOp> {
        let taps = self.taps();
        let op = taps.op.as_ref()?;
        let ours = matches!(&taps.run, Run::Id(id) if id == op.run.as_str());
        let running = crate::protocol::RunningOp {
            run: op.run.clone(),
            since_ms: op.since_ms,
            about: None,
            message_id: taps
                .current
                .as_deref()
                .filter(|_| ours)
                .and_then(|id| MessageId::new(id).ok()),
            stopping: halts(&taps, op.run.as_str()),
        };
        drop(taps);
        #[cfg(feature = "thread-steps")]
        let running = crate::protocol::RunningOp {
            about: self.step_now().map(|step| step.about),
            ..running
        };
        Some(running)
    }

    /// Stops the op of `run`, when it runs now, whatever started it (ADR
    /// `the-owner-stops-any-op`). Returns whether it ran. Another op that
    /// runs by now goes on: the owner did not see that one.
    pub fn stop_run(&self, run: &OpRunId) -> bool {
        let mut taps = self.taps();
        if taps.op.as_ref().is_none_or(|op| op.run != *run) {
            return false;
        }
        taps.halted = Some(run.clone());
        #[cfg(feature = "acp")]
        if matches!(&taps.run, Run::Id(id) if id == run.as_str()) {
            self.end_calls(&mut taps);
        }
        drop(taps);
        true
    }

    /// Whether the owner stopped the op that ran last. The mark goes, so
    /// one stop interrupts the run once. A stop of an op before that one
    /// interrupts nothing.
    pub(crate) fn take_halt(&self) -> bool {
        let mut taps = self.taps();
        let halted = taps.halted.take();
        halted.is_some() && halted.as_ref() == taps.op.as_ref().map(|op| &op.run)
    }

    /// The drive ended, so no op runs.
    pub(crate) fn rests(&self) {
        let mut taps = self.taps();
        taps.op = None;
        taps.halted = None;
    }

    /// Stops the op of the drive that runs now, whatever its message, as
    /// [`Live::stop`] does. A fresh assistant whose editor went uses it,
    /// so its loop can end. Returns whether an op ran.
    #[cfg(feature = "acp")]
    pub fn stop_current(&self) -> bool {
        let current = self.taps().current.clone();
        current.is_some_and(|message_id| self.stop(&message_id))
    }

    /// Whether the owner stopped the op of `run_id`, or the op that started
    /// that run.
    pub fn stopped(&self, run_id: &str) -> bool {
        halts(&self.taps(), run_id)
    }

    /// Why a tool call of `run_id` must not run, when the owner stopped its
    /// op.
    pub fn refusal(&self, run_id: &str) -> Option<&'static str> {
        self.stopped(run_id).then_some(STOPPED)
    }

    /// Whether the owner stopped the op of the current message. The mark
    /// goes, so one stop interrupts the run once.
    #[cfg(feature = "acp")]
    pub(crate) fn take_stop(&self) -> bool {
        std::mem::take(&mut self.taps().stopped)
    }

    /// A tool call of `run_id` starts or ends. Only the reader of the op of
    /// the current message gets it, and only when it asked for tool pieces.
    pub fn tool(&self, run_id: &str, piece: ToolPiece) {
        let Some((reader, calls)) = self.reader_of(run_id) else {
            return;
        };
        let piece = match calls {
            Calls::Hidden => return,
            Calls::Brief => ToolPiece {
                input: None,
                output: None,
                ..piece
            },
            #[cfg(feature = "acp")]
            Calls::Whole => piece,
        };
        // A sink must not block. A full or closed reader loses the piece.
        let _ = reader.try_send(Piece::Tool(piece));
    }

    #[cfg(feature = "thread-steps")]
    fn steps(&self) -> MutexGuard<'_, littleguy_core::steps::Steps> {
        // A panic while the lock is held leaves a list that is still whole.
        self.steps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes a tool call that does `about`. It runs until the answer drops,
    /// so a call that the engine cancels ends too.
    #[cfg(feature = "thread-steps")]
    pub fn step(&self, about: &str) -> RunningStep<'_> {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        RunningStep {
            number: self.steps().start(about, now_ms),
            live: self,
        }
    }

    /// The tool call that runs now, the one that started last (ADR
    /// `a-side-thread-says-what-it-does-now`).
    #[cfg(feature = "thread-steps")]
    pub fn step_now(&self) -> Option<littleguy_core::steps::Step> {
        self.steps().now().cloned()
    }

    /// Stops the pieces of `message_id`.
    pub fn forget(&self, message_id: &str) {
        self.taps().readers.remove(message_id);
    }

    /// Marks `message_id` as the message of the drive that starts.
    pub(crate) fn begin(&self, message_id: &str) {
        let mut taps = self.taps();
        taps.current = Some(message_id.to_owned());
        taps.run = Run::Unknown;
        #[cfg(feature = "acp")]
        {
            taps.stopped = false;
        }
    }

    /// Names `run_id` as the run of the op of the current message.
    pub(crate) fn expect(&self, run_id: &str) {
        self.taps().run = Run::Id(run_id.to_owned());
        #[cfg(feature = "self-debug")]
        self.traces.person(run_id);
    }

    /// What each run did. The tools record their calls here too.
    #[cfg(feature = "self-debug")]
    pub const fn traces(&self) -> &std::sync::Arc<crate::trace::Traces> {
        &self.traces
    }

    /// Takes the first run that writes as the run of the op of the current
    /// message.
    pub(super) fn expect_first(&self) {
        self.taps().run = Run::First;
    }

    /// Ends the drive of the current message.
    pub(super) fn end(&self) {
        let mut taps = self.taps();
        taps.current = None;
        taps.run = Run::Unknown;
        #[cfg(feature = "acp")]
        {
            taps.stopped = false;
        }
    }
}

/// Whether `taps` holds a stop of the op of `run_id`, or of the op that
/// started that run.
fn halts(taps: &Taps, run_id: &str) -> bool {
    #[cfg(feature = "acp")]
    if taps.stopped && matches!(&taps.run, Run::Id(run) if starts(run, run_id)) {
        return true;
    }
    taps.halted
        .as_ref()
        .is_some_and(|run| starts(run.as_str(), run_id))
}

/// A tool call that runs until this drops.
#[cfg(feature = "thread-steps")]
#[derive(Debug)]
pub struct RunningStep<'a> {
    live: &'a Live,
    number: u64,
}

#[cfg(feature = "thread-steps")]
impl Drop for RunningStep<'_> {
    fn drop(&mut self) {
        self.live.steps().end(self.number);
    }
}

impl LiveSink for Live {
    fn send(&self, event: &LiveEvent) {
        let (LiveEvent::Start { run_id, .. } | LiveEvent::Delta { run_id, .. }) = event;
        if matches!(event, LiveEvent::Start { .. }) {
            self.works(run_id);
        }
        // Every run leaves its text in the traces, watched or not.
        #[cfg(feature = "self-debug")]
        match event {
            LiveEvent::Start { .. } => self.traces.started(run_id),
            LiveEvent::Delta { text, .. } => self.traces.wrote(run_id, text),
        }
        let Some((reader, _)) = self.reader_of(run_id) else {
            return;
        };
        let piece = match event {
            LiveEvent::Start { .. } => Piece::Restart,
            LiveEvent::Delta { text, .. } => Piece::Text(text.clone()),
        };
        // A sink must not block. A full or closed reader loses the piece.
        let _ = reader.try_send(piece);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(text: &str) -> LiveEvent {
        LiveEvent::Delta {
            run_id: String::from("r"),
            step: 0,
            text: text.to_owned(),
        }
    }

    #[test]
    fn only_the_watched_message_of_the_drive_gets_its_pieces() {
        let live = Live::default();
        let (tx, mut rx) = mpsc::channel(8);
        live.watch("m-1", tx, false);
        live.send(&delta("before the drive"));
        live.begin("m-2");
        live.expect("r");
        live.send(&delta("another message"));
        live.end();
        live.begin("m-1");
        live.send(&delta("before its run is known"));
        live.expect("r");
        live.send(&LiveEvent::Start {
            run_id: String::from("r"),
            step: 0,
        });
        live.send(&delta("hello"));
        // A tick that runs next in the same drive has its own run.
        live.send(&LiveEvent::Start {
            run_id: String::from("tick"),
            step: 0,
        });
        live.send(&LiveEvent::Delta {
            run_id: String::from("tick"),
            step: 0,
            text: String::from("a tick"),
        });
        live.end();
        live.send(&delta("after the drive"));
        assert_eq!(rx.try_recv(), Ok(Piece::Restart));
        assert_eq!(rx.try_recv(), Ok(Piece::Text(String::from("hello"))));
        assert!(rx.try_recv().is_err());
    }

    #[cfg(feature = "acp")]
    #[tokio::test]
    async fn a_stop_marks_only_the_op_of_the_drive_and_ends_its_editor_calls() {
        let live = Live::default();
        assert!(!live.stop("m-1"), "no drive runs");
        live.begin("m-1");
        live.expect("r");
        let (_, waiting) = live.ask();
        assert!(!live.stop("m-2"), "another message");
        assert!(!live.stopped("r"));
        assert!(live.stop("m-1"));
        assert_eq!(
            waiting.await.unwrap(),
            crate::protocol::EditorAnswer::Failed {
                message: String::from(STOPPED)
            }
        );
        assert!(live.stopped("r"));
        assert!(!live.stopped("tick"), "a tick of the same drive runs on");
        assert!(live.take_stop());
        assert!(!live.take_stop(), "one stop interrupts once");
        assert!(live.stop("m-1"));
        live.end();
        assert!(!live.stopped("r"));
        live.begin("m-1");
        assert!(!live.take_stop(), "a new drive starts clean");
    }

    #[test]
    fn with_no_run_before_the_first_run_that_writes_is_the_op() {
        let live = Live::default();
        let (tx, mut rx) = mpsc::channel(8);
        live.watch("m-1", tx, false);
        live.begin("m-1");
        live.expect_first();
        live.send(&delta("first"));
        live.send(&LiveEvent::Delta {
            run_id: String::from("other"),
            step: 0,
            text: String::from("not ours"),
        });
        assert_eq!(rx.try_recv(), Ok(Piece::Text(String::from("first"))));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_full_or_forgotten_reader_loses_pieces_and_the_sink_never_blocks() {
        let live = Live::default();
        let (tx, mut rx) = mpsc::channel(1);
        live.watch("m-1", tx, false);
        live.begin("m-1");
        live.expect("r");
        live.send(&delta("a"));
        live.send(&delta("b"));
        live.forget("m-1");
        live.send(&delta("c"));
        assert_eq!(rx.try_recv(), Ok(Piece::Text(String::from("a"))));
        // The map held the last sender, so the channel is closed now.
        assert_eq!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected));
    }

    fn op(run: &str) -> OpRunId {
        OpRunId::new(run).unwrap()
    }

    fn start(run: &str) -> LiveEvent {
        LiveEvent::Start {
            run_id: run.to_owned(),
            step: 0,
        }
    }

    #[test]
    fn a_stop_by_run_takes_the_op_and_what_it_started() {
        let live = Live::default();
        assert_eq!(live.running(), None);
        assert!(!live.stop_run(&op("a:s1")), "nothing runs");
        live.send(&start("a:s1"));
        live.send(&start("a:s1:scout"));
        assert_eq!(live.running().unwrap().run, op("a:s1"), "a child is no op");
        assert!(!live.stop_run(&op("a:s2")));
        assert_eq!(live.refusal("a:s1"), None);
        assert!(live.stop_run(&op("a:s1")));
        assert!(live.running().unwrap().stopping);
        assert_eq!(live.refusal("a:s1"), Some(STOPPED));
        assert_eq!(live.refusal("a:s1:scout"), Some(STOPPED));
        assert_eq!(live.refusal("a:s10"), None, "another op");
        assert!(live.take_halt());
        assert!(!live.take_halt(), "one stop interrupts once");
        live.rests();
        assert_eq!(live.running(), None);
    }

    #[test]
    fn a_tool_call_names_the_op_before_a_model_call_does() {
        let live = Live::default();
        live.works("a:s1:d1");
        assert_eq!(
            live.running().unwrap().run,
            op("a:s1"),
            "a child goes on first"
        );
        assert!(live.stop_run(&op("a:s1")));
        live.send(&start("a:s1"));
        assert_eq!(live.refusal("a:s1"), Some(STOPPED), "the stop stays");
        assert!(live.take_halt());
    }

    #[test]
    fn a_stop_of_an_op_that_ended_interrupts_no_later_one() {
        let live = Live::default();
        live.send(&start("a:s1"));
        assert!(live.stop_run(&op("a:s1")));
        live.send(&start("a:s2"));
        assert!(!live.running().unwrap().stopping);
        assert_eq!(live.refusal("a:s2"), None);
        assert!(!live.take_halt());
    }

    #[test]
    fn the_op_names_its_own_message_only() {
        let live = Live::default();
        live.begin("m-1");
        live.send(&start("a:s1"));
        assert_eq!(
            live.running().unwrap().message_id,
            None,
            "a tick runs first"
        );
        live.expect("a:s2");
        live.send(&start("a:s2"));
        let now = live.running().unwrap();
        assert_eq!(now.message_id, Some(MessageId::new("m-1").unwrap()));
    }
}
