//! What a run edits (ADR `a-kept-skill-improves`).
//!
//! The engine pins the cases, runs the trials and gives the verdict. The
//! subject gives the text to edit, the way to run a trial of a text and the
//! way to store a winner.

use std::path::PathBuf;

use anyhow::Result;
use autumn_harvest_agent::{BoxFuture, ProfileOverlay};

use super::{Brain, DIAGNOSE_SYSTEM, Kind};

/// The answer to one brief for an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// The whole text with the edit in it.
    Text(String),
    /// No edit, and why.
    Drop(String),
}

/// What the store did with a winner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    /// It waits for the owner under this number.
    As(u64),
    /// It is not stored, and why.
    #[cfg_attr(
        not(feature = "skill-improve"),
        expect(dead_code, reason = "the store of the prompt refuses no winner")
    )]
    Refused(String),
}

/// How the trials of one text run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    /// The skills folder.
    pub skills: PathBuf,
    /// The overlay JSON, for a prompt.
    pub overlay: Option<String>,
}

/// What a run edits.
pub trait Subject: Send + Sync {
    /// The length of `text` in characters, as the verdict compares it.
    ///
    /// # Errors
    ///
    /// Returns an error when `text` does not decode.
    fn chars(&self, text: &str) -> Result<u64>;
    /// How the trials of `text` run.
    ///
    /// # Errors
    ///
    /// Returns an error when the skills folder cannot be written.
    fn arm(&self, text: &str) -> Result<Arm>;
    /// The skill that the trials measure, if they measure one.
    fn skill(&self) -> Option<&str> {
        None
    }
    /// Whether an edit reads the checks of the failed trials.
    fn editor_reads_checks(&self) -> bool {
        true
    }
    /// The answer of the model to the diagnosis `brief`.
    fn diagnose<'a>(&'a self, brief: &'a str) -> BoxFuture<'a, Result<String>>;
    /// An edit of `base` that fixes the cause in `evidence`, of the kind
    /// `kind`.
    fn edit<'a>(
        &'a self,
        base: &'a str,
        evidence: &'a str,
        kind: Kind,
    ) -> BoxFuture<'a, Result<Edit>>;
    /// Stores the winner for the owner, with `why` it won.
    fn store<'a>(&'a self, text: &'a str, why: &'a str) -> BoxFuture<'a, Result<Stored>>;
}

/// The prompt of the assistant. Each text is an overlay in JSON.
pub struct Prompt<'a> {
    /// The refine state.
    pub brain: &'a dyn Brain,
    /// The skills folder of the agent, which each arm shares.
    pub skills: PathBuf,
}

impl Subject for Prompt<'_> {
    fn chars(&self, text: &str) -> Result<u64> {
        Ok(self.brain.chars(&serde_json::from_str(text)?))
    }

    fn arm(&self, text: &str) -> Result<Arm> {
        Ok(Arm {
            skills: self.skills.clone(),
            overlay: Some(text.to_owned()),
        })
    }

    fn diagnose<'a>(&'a self, brief: &'a str) -> BoxFuture<'a, Result<String>> {
        self.brain.ask(DIAGNOSE_SYSTEM, brief)
    }

    fn edit<'a>(
        &'a self,
        base: &'a str,
        evidence: &'a str,
        _kind: Kind,
    ) -> BoxFuture<'a, Result<Edit>> {
        Box::pin(async move {
            let base: ProfileOverlay = serde_json::from_str(base)?;
            Ok(match self.brain.edit(&base, evidence).await? {
                Some(edit) => Edit::Text(serde_json::to_string(&edit)?),
                None => Edit::Drop(String::from("the proposer kept the prompt")),
            })
        })
    }

    fn store<'a>(&'a self, text: &'a str, _why: &'a str) -> BoxFuture<'a, Result<Stored>> {
        Box::pin(async move {
            let overlay = serde_json::from_str(text)?;
            self.brain.store(&overlay).await.map(Stored::As)
        })
    }
}
