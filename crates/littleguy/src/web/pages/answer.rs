//! The events of one chat answer, with a bubble for each model call.
//!
//! One answer can take many model calls. The model writes, calls a tool,
//! and then writes again. Each call gets a bubble of its own, so the text
//! of an earlier call stays where the owner read it. Before ADR 0058, a
//! new call cleared the one bubble and wrote over it.
//!
//! The stream sends the events of markstream and one more. A `step` event
//! closes the bubble of the call and opens the next one. The chat script
//! owns the stream and mounts markstream on each bubble (`assets/chat.js`).
//! A call that writes no text, such as a call of a tool only, gets no
//! bubble. A `tool` event says that a tool call starts or ends (ADR
//! `the-chat-says-what-it-does`). It changes no bubble.

use std::collections::VecDeque;
use std::convert::Infallible;

use autumn_plugin_markstream::sse::{Stream, StreamEvent, stream};
use autumn_web::sse::Event;
use serde::Serialize;
use tokio::sync::mpsc;

use crate::client::render;
use crate::daemon::live::Piece;
use crate::protocol::{Response as Answer, ToolPhase, ToolPiece};

/// The name of the event that opens the bubble of the next model call.
pub const EVENT_STEP: &str = "step";

/// The name of the event that says that a tool call starts or ends.
pub const EVENT_TOOL: &str = "tool";

/// One event of an answer stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerEvent {
    /// A markstream event for the bubble that is open.
    Text(StreamEvent),
    /// The bubble that is open is final. The next text goes in a new one.
    Step,
    /// A tool call starts or ends.
    Tool(ToolPiece),
}

/// A tool call as the chat script reads it.
#[derive(Serialize)]
struct ToolLine<'a> {
    call: &'a str,
    phase: ToolPhase,
    about: &'a str,
}

impl From<AnswerEvent> for Event {
    fn from(event: AnswerEvent) -> Self {
        match event {
            AnswerEvent::Text(event) => Self::from(event),
            // A browser does not dispatch an event with no data.
            AnswerEvent::Step => Self::default().event(EVENT_STEP).data("null"),
            AnswerEvent::Tool(piece) => {
                let line = ToolLine {
                    call: &piece.call,
                    phase: piece.phase,
                    about: piece.about.as_deref().unwrap_or(&piece.tool),
                };
                let data = serde_json::to_string(&line).unwrap_or_else(|_| String::from("null"));
                Self::default().event(EVENT_TOOL).data(data)
            }
        }
    }
}

/// What the stream showed, so that a new model call knows whether it needs
/// a bubble of its own.
#[derive(Debug, Default)]
pub struct Steps {
    /// The text of the bubble that is open.
    text: String,
    /// The text of the last bubble that a step closed.
    previous: String,
}

impl Steps {
    /// A model call starts. A bubble with text stays, and the call gets a
    /// new one. An empty bubble takes the call.
    pub fn restart(&mut self) -> AnswerEvent {
        if self.text.trim().is_empty() {
            self.text.clear();
            AnswerEvent::Text(StreamEvent::replace(""))
        } else {
            self.previous = std::mem::take(&mut self.text);
            AnswerEvent::Step
        }
    }

    /// The model wrote `text`.
    pub fn text(&mut self, text: String) -> AnswerEvent {
        self.text.push_str(&text);
        AnswerEvent::Text(StreamEvent::chunk(text))
    }

    /// The answer of the daemon came. It ends the stream.
    ///
    /// A reply is the text of the last model call, so it takes the place of
    /// the open bubble. A piece that a slow reader lost then does no harm.
    /// When the last call wrote nothing, the reply is often the text of
    /// the bubble before it. The open bubble then stays empty, and the
    /// chat script removes it. Any other answer is a note, such as a call
    /// that waits for an approval. It must not take the place of the text
    /// of the model, so it gets a bubble of its own.
    pub fn answer(&mut self, answer: &Answer) -> Vec<AnswerEvent> {
        let (text, ok) = chat_text(answer);
        let end = AnswerEvent::Text(if ok {
            StreamEvent::Done
        } else {
            StreamEvent::Error
        });
        let open = !self.text.trim().is_empty();
        let mut events = Vec::with_capacity(3);
        if matches!(answer, Answer::Reply { .. }) {
            let repeat = !self.previous.trim().is_empty() && text.trim() == self.previous.trim();
            if open || !repeat {
                events.push(AnswerEvent::Text(StreamEvent::replace(text.clone())));
            }
        } else {
            if open {
                events.push(AnswerEvent::Step);
            }
            events.push(AnswerEvent::Text(StreamEvent::replace(text.clone())));
        }
        self.text = text;
        events.push(end);
        events
    }
}

/// The text of an answer in the chat. A call that waits shows its card
/// under the thread, so the text points there and not to `lg approve`. A
/// connect needs `lg connect`, so its text names it.
pub fn chat_text(answer: &Answer) -> (String, bool) {
    match answer {
        Answer::Waiting {
            approval,
            connect: Some(need),
        } => (
            format!(
                "I need an account connected before I go on (request #{approval}). Run `{}`, \
                 or skip it below.",
                need.command()
            ),
            true,
        ),
        Answer::Busy {
            approval,
            connect: Some(need),
        } => (
            format!(
                "I wait for an account on request #{approval} first. Run `{}`, or skip it below.",
                need.command()
            ),
            false,
        ),
        Answer::Waiting { approval, .. } => (
            format!("I need your approval before I go on (request #{approval}). Decide it below."),
            true,
        ),
        Answer::Busy { approval, .. } => (
            format!("I wait for your decision on request #{approval} first. Decide it below."),
            false,
        ),
        other => render(other),
    }
}

/// Where the events of an answer are.
enum Feed {
    /// The pieces come from the daemon.
    Open(mpsc::Receiver<Piece>, Steps),
    /// The last events are left.
    Last(VecDeque<AnswerEvent>),
}

/// The events of one answer: the text of each model call while the model
/// writes it, then the answer. With no pieces, the stream fails at once.
pub fn answer_events(
    pieces: Option<mpsc::Receiver<Piece>>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    let start = pieces.map_or_else(
        || Feed::Last(VecDeque::from([AnswerEvent::Text(StreamEvent::Error)])),
        |pieces| Feed::Open(pieces, Steps::default()),
    );
    stream::unfold(start, |feed| async move {
        let (event, next) = match feed {
            Feed::Last(mut left) => {
                let event = left.pop_front()?;
                (event, Feed::Last(left))
            }
            Feed::Open(mut pieces, mut steps) => match pieces.recv().await {
                Some(Piece::Restart) => (steps.restart(), Feed::Open(pieces, steps)),
                Some(Piece::Text(text)) => (steps.text(text), Feed::Open(pieces, steps)),
                Some(Piece::Tool(piece)) => (AnswerEvent::Tool(piece), Feed::Open(pieces, steps)),
                // A page lends no folder, so no editor call comes either.
                #[cfg(feature = "acp")]
                Some(Piece::EditorCall(_)) => {
                    (steps.text(String::new()), Feed::Open(pieces, steps))
                }
                Some(Piece::Answer(answer)) => {
                    let mut left = VecDeque::from(steps.answer(&answer));
                    let first = left.pop_front()?;
                    (first, Feed::Last(left))
                }
                None => (
                    AnswerEvent::Text(StreamEvent::Error),
                    Feed::Last(VecDeque::new()),
                ),
            },
        };
        Some((Ok(Event::from(event)), next))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Answer {
        Answer::Reply {
            text: text.to_owned(),
            usage: None,
        }
    }

    fn chunk(text: &str) -> AnswerEvent {
        AnswerEvent::Text(StreamEvent::chunk(text))
    }

    fn replace(text: &str) -> AnswerEvent {
        AnswerEvent::Text(StreamEvent::replace(text))
    }

    const DONE: AnswerEvent = AnswerEvent::Text(StreamEvent::Done);

    #[test]
    fn one_model_call_writes_one_bubble() {
        let mut steps = Steps::default();
        assert_eq!(steps.restart(), replace(""));
        assert_eq!(steps.text(String::from("hi")), chunk("hi"));
        assert_eq!(steps.answer(&reply("hi")), [replace("hi"), DONE]);
    }

    #[test]
    fn a_second_model_call_keeps_the_text_of_the_first() {
        let mut steps = Steps::default();
        steps.restart();
        steps.text(String::from("Let me look."));
        // The tool runs. The next call opens a bubble, and never clears
        // the first one.
        assert_eq!(steps.restart(), AnswerEvent::Step);
        assert_eq!(steps.text(String::from("Found it.")), chunk("Found it."));
        assert_eq!(
            steps.answer(&reply("Found it.")),
            [replace("Found it."), DONE]
        );
    }

    #[test]
    fn a_call_with_no_text_gets_no_bubble() {
        let mut steps = Steps::default();
        steps.restart();
        // A call of a tool only, then the call that writes.
        assert_eq!(steps.restart(), replace(""));
        steps.text(String::from(" \n"));
        assert_eq!(steps.restart(), replace(""));
        steps.text(String::from("Done."));
        assert_eq!(steps.answer(&reply("Done.")), [replace("Done."), DONE]);
    }

    #[test]
    fn a_reply_that_repeats_the_last_bubble_leaves_the_empty_one_empty() {
        let mut steps = Steps::default();
        steps.restart();
        steps.text(String::from("Here it is."));
        assert_eq!(steps.restart(), AnswerEvent::Step);
        assert_eq!(steps.answer(&reply("Here it is.")), [DONE]);
        // A new reply after an empty last call still shows.
        let mut steps = Steps::default();
        steps.restart();
        steps.text(String::from("Checking."));
        steps.restart();
        assert_eq!(
            steps.answer(&reply("All good.")),
            [replace("All good."), DONE]
        );
    }

    #[test]
    fn a_wait_for_a_connect_names_the_connect() {
        let connect = Some(crate::protocol::ConnectNeed {
            integration: Some(String::from("acme")),
        });
        let waiting = chat_text(&Answer::Waiting {
            approval: 7,
            connect: connect.clone(),
        });
        let busy = chat_text(&Answer::Busy {
            approval: 7,
            connect,
        });
        assert!(waiting.1 && !busy.1);
        for (text, _) in [waiting, busy] {
            assert!(text.contains("`lg connect acme`"), "{text}");
            assert!(text.contains("#7"), "{text}");
            assert!(!text.contains("approval"), "{text}");
        }
    }

    #[test]
    fn a_note_never_takes_the_place_of_the_text_of_the_model() {
        let mut steps = Steps::default();
        steps.restart();
        steps.text(String::from("I will write the file."));
        let waiting = steps.answer(&Answer::Waiting {
            approval: 7,
            connect: None,
        });
        assert_eq!(waiting.first(), Some(&AnswerEvent::Step));
        assert_eq!(waiting.last(), Some(&DONE));
        // With nothing written, the note takes the open bubble.
        let mut steps = Steps::default();
        steps.restart();
        let failed = steps.answer(&Answer::Error {
            message: String::from("boom"),
        });
        assert_eq!(failed.len(), 2);
        assert_eq!(failed.last(), Some(&AnswerEvent::Text(StreamEvent::Error)));
    }

    #[test]
    fn a_tool_event_says_what_the_call_does() {
        let piece = |phase, about: Option<&str>| ToolPiece {
            call: String::from("r/0/c"),
            tool: String::from("run_code"),
            effect: String::from("write"),
            phase,
            about: about.map(str::to_owned),
            input: None,
            output: None,
        };
        let start = piece(ToolPhase::Start, Some("Running \"make\"\nall"));
        let text = format!("{:?}", Event::from(AnswerEvent::Tool(start)));
        assert!(text.contains(EVENT_TOOL), "{text}");
        assert!(text.contains("start"), "{text}");
        assert!(text.contains("Running"), "{text}");
        // A call with no line shows the name of its tool.
        let end = piece(ToolPhase::Failed, None);
        let text = format!("{:?}", Event::from(AnswerEvent::Tool(end)));
        assert!(
            text.contains("failed") && text.contains("run_code"),
            "{text}"
        );
    }

    #[test]
    fn a_step_is_an_event_with_data() {
        let mut steps = Steps::default();
        steps.text(String::from("a"));
        let event = Event::from(steps.restart());
        let text = format!("{event:?}");
        assert!(text.contains(EVENT_STEP), "{text}");
    }
}
