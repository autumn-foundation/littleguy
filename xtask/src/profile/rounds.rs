//! The long op of `cargo xtask profile daemon --rounds N`: one message in
//! which the agent reads N files of a project, one in each tool round, as an
//! agent that codes does before it edits.
//!
//! The project and the servers are those of [`super::pushes`]. Each round
//! asks the model with the whole op so far, so the cost of an op shows how
//! the daemon scales with its rounds. Compare two runs with the same N.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use smop::prelude::*;

/// The sizes of the files that the agent reads, in bytes. A result of a
/// tool of an agent that codes is a few KB.
const SIZES: std::ops::Range<u64> = 3_000..13_000;

/// How the message of the phase starts, before the count.
const START: &str = "Read parts of the project: ";

/// The parts of the op, each with its label and its function.
const PARTS: [(&str, &str); 3] = [
    ("model stack", super::PER_OP[1].1),
    ("mask", "<lg::masking::Masked>::masked "),
    (
        "model adapter",
        "<littleguy_models::openai::OpenAiModel as autumn_harvest_agent::model::AgentModel>::chat_stream::{closure#0} ",
    ),
];

/// The message that asks for `rounds` reads.
pub fn message(rounds: u32) -> String {
    format!("{START}{rounds} of them.")
}

/// How many reads the message `text` asks for, or `None` when it is another
/// message.
pub fn asked(text: &str) -> Option<usize> {
    let (_, rest) = text.split_once(START)?;
    rest.split(' ').next()?.parse().ok()
}

/// The reads that the model asks for.
#[derive(Debug, Default)]
pub struct Reads {
    /// The files of the project, in name order.
    files: Vec<String>,
    /// The reads that it asked for so far. A context reset drops old results
    /// from a request, so a count of the results there would start again.
    given: AtomicUsize,
}

impl Reads {
    /// The files at the top of `source` with a size in [`SIZES`].
    pub fn of(source: &Path) -> Result<Self> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(source).context("listing the project")? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_file() && SIZES.contains(&meta.len()) {
                files.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        files.sort_unstable();
        ensure!(!files.is_empty(), "the project has no file to read");
        Ok(Self {
            files,
            given: AtomicUsize::new(0),
        })
    }

    /// How many reads the model asked for.
    pub fn given(&self) -> usize {
        self.given.load(Ordering::Relaxed)
    }

    /// The next read, or `None` when all the `rounds` came.
    pub fn next(&self, rounds: usize) -> Option<(&'static str, serde_json::Value)> {
        let given = self.given();
        if given >= rounds {
            return None;
        }
        self.given.store(given + 1, Ordering::Relaxed);
        let file = self.files.get(given % self.files.len().max(1))?;
        Some((
            "project_read",
            serde_json::json!({"project": "app", "path": file}),
        ))
    }
}

/// The lines of the summary on the op of `rounds` reads. The sync is an op
/// of its own, with one round and nothing to mask.
pub fn lines(tree: &str, rounds: u32) -> Vec<String> {
    PARTS
        .iter()
        .filter_map(|(label, name)| {
            let (cost, _) = super::per_call(tree, name)?;
            let each = cost.checked_div(rounds.into())?;
            Some(format!("{label}: {each} instructions per round"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_reads_one_file_in_each_round_and_ends() {
        let reads = Reads {
            files: vec![String::from("a.rs"), String::from("b.rs")],
            given: AtomicUsize::new(0),
        };
        let path = || reads.next(3).map(|(_, input)| input["path"].clone());
        assert_eq!(path(), Some("a.rs".into()));
        assert_eq!(path(), Some("b.rs".into()));
        assert_eq!(path(), Some("a.rs".into()));
        assert_eq!(path(), None);
        assert_eq!(reads.given(), 3);
    }

    #[test]
    fn the_message_says_how_many() {
        assert_eq!(asked(&message(40)), Some(40));
        assert_eq!(asked("Make change 3 and push it."), None);
    }

    #[test]
    fn the_project_has_enough_files_to_read() -> Result<()> {
        let source = super::super::super::repo_root().join("crates/littleguy-core/src");
        assert!(Reads::of(&source)?.files.len() > 40);
        Ok(())
    }

    #[test]
    fn the_lines_divide_the_cost_by_the_rounds() {
        let tree = "\
 9,000 ( 8.00%)  < /src/masking.rs:chat_stream (6x) [/lg]
 9,000 ( 8.00%)  *  /src/masking.rs:<lg::masking::Masked>::masked [/lg]
";
        assert_eq!(lines(tree, 3), ["mask: 3000 instructions per round"]);
        assert_eq!(lines(tree, 0), [] as [String; 0]);
    }
}
