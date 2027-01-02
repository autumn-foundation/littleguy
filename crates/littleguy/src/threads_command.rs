//! `lg threads`: the side threads of the assistant on the command line (ADR
//! `a-littleguy-has-side-threads`).

use clap::Subcommand;
use littleguy_core::SubthreadId;

use crate::client;
use crate::protocol::Request;

/// What `lg threads` does. Without a command, it lists the threads.
#[derive(Debug, Subcommand)]
pub enum ThreadsCommand {
    /// Open a side thread. It runs nothing until its first message, which
    /// `lg chat --thread` sends. A thread with no name takes it from that
    /// message.
    New {
        /// The name.
        name: Option<String>,
        /// The model that it runs on.
        #[cfg(feature = "thread-picker")]
        #[command(flatten)]
        model: crate::thread_picker::ModelFlags,
    },
    /// Print the status, model choice and conversation of a side thread.
    Show {
        /// The number of the thread, from `lg threads`.
        thread: SubthreadId,
    },
    /// Send a side thread to the main chat, which reads it and goes on from
    /// there.
    Send {
        /// The number of the thread.
        thread: SubthreadId,
        /// What the main chat should do with it.
        note: Vec<String>,
    },
    /// Give a side thread another name.
    Rename {
        /// The number of the thread.
        thread: SubthreadId,
        /// The new name.
        name: String,
    },
    /// Put a side thread away. It keeps its history, and takes no message
    /// until you restore it.
    Archive {
        /// The number of the thread.
        thread: SubthreadId,
    },
    /// Take an archived side thread back.
    Restore {
        /// The number of the thread.
        thread: SubthreadId,
    },
    /// Send each message again that got no answer, such as after an error of
    /// the model provider. Without a number, in each thread.
    #[cfg(feature = "thread-resend")]
    Resend {
        /// The number of the thread.
        thread: Option<SubthreadId>,
    },
    /// Let each message of a side thread go that got no answer.
    #[cfg(feature = "thread-resend")]
    Dismiss {
        /// The number of the thread.
        thread: SubthreadId,
    },
    /// Let a side thread go on with the work of a turn that stopped early,
    /// such as one that used up its tool rounds. Without a number, each
    /// thread that can.
    #[cfg(feature = "thread-go-on")]
    GoOn {
        /// The number of the thread.
        thread: Option<SubthreadId>,
    },
}

impl ThreadsCommand {
    /// The request of `command`, or the list without one.
    #[must_use]
    pub fn request(command: Option<Self>) -> Request {
        match command {
            None => Request::Subthreads,
            Some(Self::New {
                name,
                #[cfg(feature = "thread-picker")]
                model,
            }) => Request::SubthreadOpen {
                key: client::fresh_message_id(),
                title: name,
                project: None,
                #[cfg(feature = "thread-picker")]
                model: model.choice(),
                #[cfg(not(feature = "thread-picker"))]
                model: None,
            },
            Some(Self::Show { thread }) => beside(Some(thread), Request::History),
            Some(Self::Send { thread, note }) => Request::Chat {
                message_id: client::fresh_message_id(),
                text: to_main(thread, &note.join(" ")),
            },
            Some(Self::Rename { thread, name }) => Request::SubthreadRename {
                thread,
                title: name,
            },
            Some(Self::Archive { thread }) => Request::SubthreadArchive { thread },
            Some(Self::Restore { thread }) => Request::SubthreadRestore { thread },
            #[cfg(feature = "thread-resend")]
            Some(Self::Resend { thread }) => Request::SubthreadResend {
                thread,
                message: None,
            },
            #[cfg(feature = "thread-resend")]
            Some(Self::Dismiss { thread }) => Request::SubthreadDismiss {
                thread,
                message: None,
            },
            #[cfg(feature = "thread-go-on")]
            Some(Self::GoOn { thread }) => Request::SubthreadGoOn { thread },
        }
    }
}

/// `request` for the side thread `thread`, or for the main chat without
/// one.
#[must_use]
pub fn beside(thread: Option<SubthreadId>, request: Request) -> Request {
    match thread {
        Some(thread) => Request::InSubthread {
            thread,
            request: Box::new(request),
        },
        None => request,
    }
}

/// The message that sends the owner's side thread `id` to the main chat, with
/// the words `note` of the owner after it.
///
/// The main chat reads the thread itself, so the message carries no text of
/// the thread as words of the owner.
#[must_use]
pub fn to_main(id: SubthreadId, note: &str) -> String {
    let note = note.trim();
    let gap = if note.is_empty() { "" } else { " " };
    format!("Read side thread {id} with read_thread, and go on from there.{gap}{note}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_goes_to_the_main_chat_with_the_words_of_the_owner() {
        let id = SubthreadId::new(3).unwrap();
        let plain = to_main(id, "  ");
        assert_eq!(
            plain,
            "Read side thread #3 with read_thread, and go on from there."
        );
        assert_eq!(to_main(id, " Ship it. "), format!("{plain} Ship it."));
    }
}
