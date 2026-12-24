//! Each `toml` block of `README.md`, given to `lg serve` as written.
//!
//! A reader copies a block into a fresh `lg.toml` and starts the daemon.
//! The run does the same with the default build, one block at a time. The
//! daemon starts, or it stops with a message. A message is a next step when
//! it names a value or a path that only the reader has, or the command that
//! builds the missing feature. Any other stop leaves the reader stuck.

use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use smop::prelude::*;

use super::{Background, FAILURE_CAP, Home, Step, message};

/// The home of the build. Block `n` takes the slot `n` places after it.
const BUILD_SLOT: u32 = 2000;

/// One `toml` block of a markdown file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The line of its first setting, from 1.
    pub line: usize,
    /// The heading above it.
    pub heading: String,
    /// The text between the fences.
    pub text: String,
}

/// The `toml` blocks of `markdown`, in order.
#[must_use]
pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut found = Vec::new();
    let mut heading = "";
    // The language of the open fence, and the block that it fills.
    let mut open: Option<Option<Block>> = None;
    for (number, line) in (1..).zip(markdown.lines()) {
        let fence = line.trim_start().strip_prefix("```");
        match (&mut open, fence) {
            (Some(_), Some(_)) => found.extend(open.take().flatten()),
            (Some(Some(block)), None) => {
                block.text.push_str(line);
                block.text.push('\n');
            }
            (Some(None), None) => {}
            (None, Some(language)) => {
                open = Some((language.trim() == "toml").then(|| Block {
                    line: number + 1,
                    heading: heading.to_owned(),
                    text: String::new(),
                }));
            }
            (None, None) => {
                if line.starts_with('#') {
                    heading = line.trim_start_matches('#').trim();
                }
            }
        }
    }
    found
}

/// What `lg serve` does with a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The daemon starts.
    Starts,
    /// It stops and names a variable or a path of the reader's machine.
    NeedsValue,
    /// It stops for a feature and gives the command that builds it in.
    NamesCommand,
    /// It stops and gives no next step.
    Stuck,
}

impl Verdict {
    /// The verdict of a daemon that stopped with `message`.
    #[must_use]
    pub fn of_stop(message: &str) -> Self {
        if message.contains("built without it") {
            return if message.contains("--features ") {
                Self::NamesCommand
            } else {
                Self::Stuck
            };
        }
        let names_value = message
            .split(|c: char| c.is_whitespace() || "`,;:\"'()".contains(c))
            .any(|word| is_variable(word) || (word.len() > 1 && word.starts_with('/')));
        if names_value {
            Self::NeedsValue
        } else {
            Self::Stuck
        }
    }

    /// The verdict as the table shows it.
    const fn label(self) -> &'static str {
        match self {
            Self::Starts => "starts",
            Self::NeedsValue => "needs a value of yours",
            Self::NamesCommand => "names the build command",
            Self::Stuck => "STUCK",
        }
    }
}

/// Whether `word` is an environment variable such as `LG_HOOK_TOKEN`.
fn is_variable(word: &str) -> bool {
    word.contains('_')
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Builds the default `lg` and returns its path. The run starts the binary
/// itself, so each block can have a `HOME` of its own: a block may name a
/// folder under `~`. The build gets the environment of the other steps, so
/// cargo does not build `lg` twice.
fn build(root: &Path) -> Result<PathBuf> {
    let argv = ["cargo", "build", "--quiet", "--bin", "lg"];
    let step = Step {
        argv: argv.map(String::from).to_vec(),
        line: argv.join(" "),
        background: false,
        expect: None,
    };
    let status = Home::new(BUILD_SLOT)?
        .command(root, &step)?
        .status()
        .context("building lg")?;
    if !status.success() {
        bail!("the default build of lg failed: {status}");
    }
    Ok(root.join("target").join("debug").join("lg"))
}

/// Starts `lg serve` on `block` in a fresh home, and stops it again.
fn serve(root: &Path, lg: &Path, slot: u32, block: &Block) -> Result<(Verdict, String)> {
    let home = Home::new(slot)?;
    let config = home.config().join("littleguy");
    fs::create_dir_all(&config)?;
    fs::write_string(config.join("lg.toml"), &block.text)?;
    let step = Step {
        argv: vec![lg.display().to_string(), String::from("serve")],
        line: String::from("lg serve"),
        background: true,
        expect: None,
    };
    let out = home.dir.join("serve.log");
    let child = home
        .command(root, &step)?
        .env("HOME", &home.dir)
        .stdin(Stdio::null())
        .stdout(File::create(&out)?)
        .stderr(File::create(&out)?)
        .spawn()
        .with_context(|| format!("serving the block at line {}", block.line))?;
    let mut daemon = Background { child };
    let socket = home.dir.join("data").join("littleguy").join("lg.sock");
    let deadline = Instant::now() + FAILURE_CAP;
    loop {
        if daemon.child.try_wait()?.is_some() {
            let text = message(&std::fs::read_to_string(&out).unwrap_or_default());
            return Ok((Verdict::of_stop(&text), text));
        }
        if socket.exists() {
            return Ok((Verdict::Starts, String::new()));
        }
        if Instant::now() > deadline {
            return Ok((Verdict::Stuck, String::from("no socket before the cap")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Serves each block of `readme` and writes the outcomes to `log`. Returns
/// the table of the blocks that stop, with a count of each verdict, and the
/// number of blocks that leave the reader stuck.
///
/// # Errors
///
/// Returns an error when `lg` does not build or the README has no block.
pub fn run(root: &Path, readme: &str, log: &mut String) -> Result<(String, usize)> {
    let blocks = blocks(readme);
    if blocks.is_empty() {
        bail!("README.md has no `toml` block");
    }
    let lg = build(root)?;
    let mut table =
        String::from("| README.md | section | lg serve | message |\n|---|---|---|---|\n");
    let mut verdicts = Vec::new();
    writeln!(log, "## the config blocks")?;
    for (slot, block) in (BUILD_SLOT + 1..).zip(&blocks) {
        let (verdict, text) = serve(root, &lg, slot, block)?;
        verdicts.push(verdict);
        let label = verdict.label();
        writeln!(log, "README.md:{} {label}", block.line)?;
        for line in text.lines() {
            writeln!(log, "  | {line}")?;
        }
        if verdict != Verdict::Starts {
            let first = text.lines().next().unwrap_or("").replace('|', "\\|");
            writeln!(
                table,
                "| {} | {} | {label} | `{first}` |",
                block.line, block.heading
            )?;
        }
    }
    let count = |verdict| verdicts.iter().filter(|&&found| found == verdict).count();
    writeln!(
        table,
        "{} config blocks: {} start, {} need a value of yours, {} name the build command, {} stuck",
        blocks.len(),
        count(Verdict::Starts),
        count(Verdict::NeedsValue),
        count(Verdict::NamesCommand),
        count(Verdict::Stuck)
    )?;
    Ok((table, count(Verdict::Stuck)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_keep_their_line_and_heading_and_skip_other_fences() {
        let markdown = "# a\n```sh\n# not a heading\nx = 1\n```\n## b\n```toml\n# c\n[d]\n```\n";
        assert_eq!(
            blocks(markdown),
            [Block {
                line: 8,
                heading: String::from("b"),
                text: String::from("# c\n[d]\n"),
            }]
        );
    }

    #[test]
    fn a_stop_is_a_next_step_only_with_a_value_a_path_or_a_command() {
        for (message, verdict) in [
            (
                "error: `LG_HOOK_TOKEN` is not set: the hooks need a bearer token",
                Verdict::NeedsValue,
            ),
            (
                "error: the work_dir /app of the host backend is not a folder",
                Verdict::NeedsValue,
            ),
            (
                "error: [google] needs the `google` feature, and this lg is built without it",
                Verdict::Stuck,
            ),
            (
                "error: this lg is built without it. Run `cargo install --features google`",
                Verdict::NamesCommand,
            ),
            (
                "error: a config must name its `owner`, not USER",
                Verdict::Stuck,
            ),
        ] {
            assert_eq!(Verdict::of_stop(message), verdict, "{message}");
        }
    }
}
