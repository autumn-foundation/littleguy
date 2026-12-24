//! The metaskill file of the agent (ADR `a-metaskill-writes-the-skill`,
//! step 1).
//!
//! `<skills dir>/.metaskill/METASKILL.md` holds the guide that a task
//! skill is written from. The skills folder skips a folder whose name
//! starts with a dot, so the metaskill never loads as a skill. With no
//! file, the agent uses the starting text that lg ships. A write checks
//! the text with [`littleguy_core::metaskill::parse`] first, and moves the
//! last file into the retired folder, so no version is lost. Each read
//! goes to the file, so an edit counts at the next use.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

/// The folder of the metaskill, in the skills folder.
pub const DIR: &str = ".metaskill";

/// The file of the metaskill, in its folder.
pub const FILE: &str = "METASKILL.md";

/// The starting text that lg ships, written by hand from the skill
/// authoring guide of the fleet and the guide of the paper.
pub const STARTING: &str = include_str!("metaskill/METASKILL.md");

/// The metaskill that the agent uses now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metaskill {
    /// The text in use.
    pub text: String,
    /// Whether the text is the starting text, since no file is there.
    pub shipped: bool,
    /// The digest of the text in use, which names its version.
    pub digest: String,
    /// The problems of a file that the check refuses. The agent then uses
    /// the starting text, and `text` is the file as it is.
    pub problems: Vec<String>,
}

impl Metaskill {
    /// The text that writes a task skill: the file, or the starting text
    /// while the check refuses the file.
    #[must_use]
    pub fn in_use(&self) -> &str {
        if self.problems.is_empty() {
            &self.text
        } else {
            STARTING
        }
    }
}

/// The path of the metaskill file of the skills folder `dir`.
#[must_use]
pub fn path(dir: &Path) -> PathBuf {
    dir.join(DIR).join(FILE)
}

/// Reads the metaskill of the skills folder `dir`.
///
/// # Errors
///
/// Returns an error when the file is there and cannot be read.
pub fn load(dir: &Path) -> Result<Metaskill> {
    let file = path(dir);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => littleguy_core::metaskill::without_mark(&text).to_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Metaskill {
                text: STARTING.to_owned(),
                shipped: true,
                digest: digest(STARTING),
                problems: Vec::new(),
            });
        }
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", file.display()));
        }
    };
    let problems = littleguy_core::metaskill::parse(&text)
        .err()
        .unwrap_or_default();
    // A file that the check refuses is shown, but the starting text is
    // the one in use, so its digest names the starting text.
    let used = if problems.is_empty() { &text } else { STARTING };
    Ok(Metaskill {
        digest: digest(used),
        text,
        shipped: false,
        problems,
    })
}

/// Writes `text` as the metaskill of the skills folder `dir`, after the
/// check. The last file goes to the retired folder of the metaskill first.
/// Returns the problems of a text that the check refuses, and writes
/// nothing then.
///
/// # Errors
///
/// Returns an error when a file cannot be moved or written.
pub fn write(dir: &Path, text: &str) -> Result<Vec<String>> {
    let text = normal(text);
    if let Err(problems) = littleguy_core::metaskill::parse(&text) {
        return Ok(problems);
    }
    let file = path(dir);
    let folder = dir.join(DIR);
    std::fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
    if file.exists() {
        let retired = folder.join(crate::skills::RETIRED);
        std::fs::create_dir_all(&retired)
            .with_context(|| format!("creating {}", retired.display()))?;
        let stamp = jiff::Timestamp::now()
            .strftime("%Y%m%dT%H%M%S%3f")
            .to_string();
        // Two writes in one millisecond get two names.
        let target = std::iter::once(format!("METASKILL-{stamp}.md"))
            .chain((2..=u32::MAX).map(|n| format!("METASKILL-{stamp}-{n}.md")))
            .map(|name| retired.join(name))
            .find(|target| !target.exists())
            .unwrap_or_else(|| retired.join(format!("METASKILL-{stamp}.md")));
        std::fs::rename(&file, &target)
            .with_context(|| format!("moving {} to {}", file.display(), target.display()))?;
    }
    std::fs::write(&file, text).with_context(|| format!("writing {}", file.display()))?;
    Ok(Vec::new())
}

/// The text with Unix line ends, one final line end and no byte order
/// mark. A form sends Windows line ends, and some Windows editors put the
/// mark first.
fn normal(text: &str) -> String {
    let mut text = littleguy_core::metaskill::without_mark(text)
        .replace("\r\n", "\n")
        .trim_end()
        .to_owned();
    text.push('\n');
    text
}

/// The digest of a metaskill text.
fn digest(text: &str) -> String {
    crate::skill_evals::digest([text.as_bytes()])
}

pub mod edit;

#[cfg(test)]
mod tests;
