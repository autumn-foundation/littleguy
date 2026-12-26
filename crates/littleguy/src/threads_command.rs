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
    },
    /// Print the conversation of a side thread.
    Show {
        /// The number of the thread, from `lg threads`.
        thread: SubthreadId,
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
}

impl ThreadsCommand {
    /// The request of `command`, or the list without one.
    #[must_use]
    pub fn request(command: Option<Self>) -> Request {
        match command {
            None => Request::Subthreads,
            Some(Self::New { name }) => Request::SubthreadOpen {
                key: client::fresh_message_id(),
                title: name,
            },
            Some(Self::Show { thread }) => beside(Some(thread), Request::History),
            Some(Self::Rename { thread, name }) => Request::SubthreadRename {
                thread,
                title: name,
            },
            Some(Self::Archive { thread }) => Request::SubthreadArchive { thread },
            Some(Self::Restore { thread }) => Request::SubthreadRestore { thread },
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
