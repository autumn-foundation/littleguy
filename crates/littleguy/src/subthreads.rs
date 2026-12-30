//! What a side thread shares with the chat that hosts it (ADR
//! `a-littleguy-has-side-threads`).
//!
//! A side thread is one more conversation of the same assistant, in the
//! same process. It has its own runtime file, so it runs beside the main
//! chat. It shares the memory, the config, the skills and the tools.
//!
//! A [`Seat`] is what the daemon of a thread gets from the main daemon. The
//! marks of an op, such as the mark of outside text and the wait for a
//! decision, are not in it: each daemon keeps its own.

use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::{AgentModel, BoxFuture};
use littleguy_core::SubthreadId;
use littleguy_core::thread_model::ThreadModel;
use littleguy_stores::SqliteStores;

#[cfg(feature = "projects")]
pub mod holds;
pub mod lookup;

/// The place of a side thread in the daemon that hosts it.
#[derive(Clone)]
pub struct Seat {
    /// The thread.
    pub id: SubthreadId,
    /// The project where it has a project Sprite of its own.
    pub project: Option<String>,
    /// The model that it asked for. `None` is the one of the main chat.
    pub model: Option<ThreadModel>,
    /// The database path of the main chat. The overlays live beside it.
    #[cfg(feature = "refine")]
    pub home_db: std::path::PathBuf,
    /// The memory store, where the approvals are those of this thread only.
    pub stores: Arc<SqliteStores>,
    /// The main chat, for the tool that reads it.
    pub main: lookup::MainChat,
    /// What the conversations share of each project.
    #[cfg(feature = "projects")]
    pub holds: Arc<holds::Holds>,
    /// The background jobs. The registry of the main chat holds them all,
    /// so one limit counts them.
    #[cfg(feature = "jobs")]
    pub jobs: Option<Arc<crate::jobs::Jobs>>,
    /// The bell of this thread: the end of a job that it started wakes it,
    /// not the main chat (ADR `a-thread-with-its-own-sprite`).
    #[cfg(feature = "jobs")]
    pub job_waker: Arc<dyn crate::jobs::Waker>,
    /// The wakes. The main chat runs each one.
    #[cfg(feature = "followups")]
    pub wake_links: crate::plans::WakeLinks,
    /// The chat clients of the main chat, for the notice of a call that
    /// waits (ADR `a-side-thread-asks-in-the-chat`).
    #[cfg(feature = "thread-notices")]
    pub chats: Arc<crate::chats::Chats>,
    /// The approver of the main chat, who also decides here.
    #[cfg(feature = "thread-notices")]
    pub approver: crate::chats::Approver,
    /// The bell of the mutant runner of the main chat.
    #[cfg(feature = "mutants")]
    pub mutants: crate::mutants::Bell,
}

impl std::fmt::Debug for Seat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Seat")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Builds the models that the threads ask for (ADR
/// `a-thread-picks-its-model`).
pub trait Models: std::fmt::Debug + Send + Sync {
    /// The model of `choice`.
    ///
    /// # Errors
    ///
    /// Returns an error when the choice cannot run, such as one with no key.
    fn build(&self, choice: &ThreadModel) -> anyhow::Result<Arc<dyn AgentModel>>;

    /// `choice` with each part that it leaves out: the one that
    /// [`build`](Self::build) takes now. A thread keeps it, so a later change
    /// of `[model]` moves no thread.
    ///
    /// # Errors
    ///
    /// Returns an error when the choice cannot run.
    fn filled(&self, choice: &ThreadModel) -> anyhow::Result<ThreadModel>;

    /// The window of the model of `choice`.
    fn window<'a>(
        &'a self,
        choice: &'a ThreadModel,
    ) -> BoxFuture<'a, Option<crate::window::Window>>;
}

/// Keeps the runtime files of the threads in the durable store, so a
/// thread outlives its host (ADR `durability`).
pub trait Files: std::fmt::Debug + Send + Sync {
    /// Brings the runtime file `file` of the thread folder `folder` level
    /// with the durable store. A host that lost the file gets it back. It
    /// blocks.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot be read or the file cannot be
    /// written.
    fn settle(&self, folder: &str, file: &Path) -> anyhow::Result<()>;

    /// Ships each change of `file` until the answer drops. The drop ships
    /// the last changes, and it blocks.
    ///
    /// # Errors
    ///
    /// Returns an error when the ship cannot start.
    fn ship(&self, folder: &str, file: &Path) -> anyhow::Result<Box<dyn Send>>;

    /// Ships the workspace files beside `file` once, for a change that no
    /// turn makes. It blocks.
    ///
    /// # Errors
    ///
    /// Returns an error when the store refuses a file.
    fn ship_workspace(&self, folder: &str, file: &Path) -> anyhow::Result<()>;
}

/// The longest name that a thread takes from its first message, in
/// characters.
const NAME_CHARS: usize = 60;

/// The name of a thread from `text`, its first message: the first line
/// that has text, cut at a word. `None` when no line has text.
#[must_use]
pub fn name_from(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    if line.chars().count() <= NAME_CHARS {
        return Some(line.to_owned());
    }
    let cut: String = line.chars().take(NAME_CHARS).collect();
    let words = cut
        .rsplit_once(char::is_whitespace)
        .map_or(cut.as_str(), |(words, _)| words);
    Some(format!("{}…", words.trim_end()))
}

/// The tail of the system text of a side thread. `project` is the one where
/// it has a project Sprite of its own.
#[must_use]
pub fn system_tail(id: SubthreadId, project: Option<&str>) -> String {
    let own = project.map_or_else(String::new, |project| {
        format!(
            " This thread works on the project `{project}`, and it has a project Sprite of its own \
             there, which no other conversation uses."
        )
    });
    format!(
        "\n\nThis conversation is side thread {id} of yours, for one job. Your main chat with \
         the owner goes on beside it, and other threads can run too. You share your memory, \
         skills and tools with them, not the conversation: `read_main_chat` reads the main \
         chat. Your workspace files are a copy from the start of this thread. A project that \
         you code in has a checkout of its own for this thread, so start with `project_sync`, \
         and push to a topic of your own. Stay on the job \
         of this thread. When your main chat gave you the job, your last message is your \
         report to it, so say there what you did and what is open. The end of a job that you start here \
         wakes this thread, and so does a failed check on a branch that you pushed from it. Your \
         other wakes and your heartbeats run in the main chat.{own}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_the_first_line_with_text() {
        assert_eq!(
            name_from("\n  Fix the docs \nand more").unwrap(),
            "Fix the docs"
        );
        assert_eq!(name_from(" \n\t"), None);
    }

    #[test]
    fn a_long_name_ends_at_a_word() {
        let name = name_from(&"word ".repeat(40)).unwrap();
        assert!(name.ends_with("word…"), "{name}");
        assert!(name.chars().count() <= NAME_CHARS + 1);
        let solid = name_from(&"é".repeat(90)).unwrap();
        assert_eq!(solid.chars().count(), NAME_CHARS + 1);
    }

    #[test]
    fn the_tail_names_the_thread() {
        let tail = system_tail(SubthreadId::new(3).unwrap(), None);
        assert!(tail.contains("side thread #3"), "{tail}");
        assert!(!tail.contains("of its own there"), "{tail}");
        let own = system_tail(SubthreadId::new(3).unwrap(), Some("app"));
        assert!(own.contains("project `app`"), "{own}");
    }
}
