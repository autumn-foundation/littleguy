//! Each `toml` block of `README.md`, given to `lg serve` as written.
//!
//! A reader copies a block into a fresh `lg.toml` and starts the daemon.
//! The run does the same with the default build, or with the features of
//! `--features`, one block at a time. The daemon starts, or it stops with a
//! message. When the message names a variable that is not set, the run sets
//! it to a stand-in and starts again, as the reader does. So it also meets
//! the errors behind the first one.
//!
//! A last message is a next step when it names a value or a path that only
//! the reader has, a setting to write, or the command that builds the
//! missing feature. Any other stop leaves the reader stuck.
//!
//! A stand-in opens nothing, and the proxy of each daemon is a dead port of
//! the loopback, so no block reaches a real service.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::time::{Duration, Instant};

use smop::prelude::*;

use super::{Background, FAILURE_CAP, Home, Step, message};

/// The home of the build. Block `n` takes the slot `n` places after it.
const BUILD_SLOT: u32 = 2000;

/// The most starts of one block. Each start sets one more variable.
const MAX_STARTS: usize = 8;

/// A proxy that never answers: the discard port of the loopback.
const DEAD_PROXY: &str = "http://127.0.0.1:9";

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
    /// It stops and gives the setting to write in `lg.toml`.
    NamesSetting,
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
        if names_setting(message) {
            return Self::NamesSetting;
        }
        let names_value = words(message)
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
            Self::NamesSetting => "names the setting",
            Self::NamesCommand => "names the build command",
            Self::Stuck => "STUCK",
        }
    }
}

/// The words of `message`, with quotes and punctuation removed.
fn words(message: &str) -> impl Iterator<Item = &str> {
    message.split(|c: char| c.is_whitespace() || "`,;:\"'()".contains(c))
}

/// Whether `message` tells the reader to write a setting, such as
/// "use `backend = \"process\"`" or "add a `[hooks]` section". A setting
/// that it only quotes does not count.
fn names_setting(message: &str) -> bool {
    let lower = message.to_lowercase();
    if lower.contains("add a [") {
        return true;
    }
    ["set `", "use `", "add `"].iter().any(|verb| {
        lower
            .split(verb)
            .skip(1)
            .filter_map(|rest| rest.split('`').next())
            .any(|setting| setting.contains(" = "))
    })
}

/// The first variable that `message` names and `given` does not hold.
fn unset<'a>(message: &'a str, given: &BTreeMap<String, String>) -> Option<&'a str> {
    words(message).find(|word| is_variable(word) && !given.contains_key(*word))
}

/// A stand-in for a key or a token: 32 random bytes in base64, made as the
/// README makes `LG_SAN_MATEO_KEY`. A block can open a hook on each address
/// of the machine for a moment, so no one can guess its token.
fn stand_in() -> Result<String> {
    let output = Process::new("openssl")
        .args(["rand", "-base64", "32"])
        .output()
        .context("running openssl for a stand-in key")?;
    if !output.status.success() {
        bail!("openssl made no stand-in key: {}", output.status);
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Whether `word` is an environment variable such as `LG_HOOK_TOKEN`.
fn is_variable(word: &str) -> bool {
    word.contains('_')
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Builds `lg`, with `features` on top of the default ones, and returns its path. The run starts the binary
/// itself, so each block can have a `HOME` of its own: a block may name a
/// folder under `~`. The build gets the environment of the other steps, so
/// cargo does not build `lg` twice.
fn build(root: &Path, features: Option<&str>) -> Result<PathBuf> {
    let mut argv = vec!["cargo", "build", "--quiet", "--bin", "lg"];
    if let Some(features) = features {
        argv.extend(["--features", features]);
    }
    let step = Step {
        argv: argv.iter().map(|word| (*word).to_owned()).collect(),
        line: argv.join(" "),
        background: false,
        expect: None,
    };
    let status = Home::new(BUILD_SLOT)?
        .command(root, &step)?
        .status()
        .context("building lg")?;
    if !status.success() {
        bail!("the build of lg failed: {status}");
    }
    Ok(root.join("target").join("debug").join("lg"))
}

/// The step that runs the binary `lg` with `word`.
fn lg_word(lg: &Path, word: &str) -> Step {
    Step {
        argv: vec![lg.display().to_string(), word.to_owned()],
        line: format!("lg {word}"),
        background: false,
        expect: None,
    }
}

/// Starts `lg serve` on `block` in a fresh home with the variables of
/// `given`, and stops it again. The daemon starts when it answers
/// `lg pairs`: the socket alone is there before a late error.
fn serve(
    root: &Path,
    lg: &Path,
    slot: u32,
    block: &Block,
    given: &BTreeMap<String, String>,
) -> Result<(Verdict, String)> {
    let home = Home::new(slot)?;
    let config = home.config().join("littleguy");
    fs::create_dir_all(&config)?;
    fs::write_string(config.join("lg.toml"), &block.text)?;
    let out = home.dir.join("serve.log");
    let child = home
        .command(root, &lg_word(lg, "serve"))?
        .env("HOME", &home.dir)
        .env("HTTP_PROXY", DEAD_PROXY)
        .env("HTTPS_PROXY", DEAD_PROXY)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .envs(given)
        .stdin(Stdio::null())
        .stdout(File::create(&out)?)
        .stderr(File::create(&out)?)
        .spawn()
        .with_context(|| format!("serving the block at line {}", block.line))?;
    let mut daemon = Background { child };
    let socket = home.dir.join("data").join("littleguy").join("lg.sock");
    let deadline = Instant::now() + FAILURE_CAP;
    // The probe runs beside the wait. The daemon binds the socket before it
    // answers, so a probe can hang, and the cap must still end the run.
    let mut probe: Option<Background> = None;
    loop {
        if daemon.child.try_wait()?.is_some() {
            let text = message(&std::fs::read_to_string(&out).unwrap_or_default());
            return Ok((Verdict::of_stop(&text), text));
        }
        if socket.exists() {
            let mut asked = match probe.take() {
                Some(asked) => asked,
                None => Background {
                    child: home
                        .command(root, &lg_word(lg, "pairs"))?
                        .env("HOME", &home.dir)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .context("asking the daemon for its pairs")?,
                },
            };
            match asked.child.try_wait()? {
                Some(status) if status.success() => {
                    return Ok((Verdict::Starts, String::new()));
                }
                // The next turn asks again.
                Some(_) => {}
                None => probe = Some(asked),
            }
        }
        if Instant::now() > deadline {
            return Ok((Verdict::Stuck, String::from("no answer before the cap")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Serves `block`, and sets each variable that a message asks for. Returns
/// the last verdict and message, and the names of the variables.
fn follow(
    root: &Path,
    lg: &Path,
    slot: u32,
    block: &Block,
) -> Result<(Verdict, String, Vec<String>)> {
    let mut given = BTreeMap::new();
    let mut names = Vec::new();
    loop {
        let (verdict, text) = serve(root, lg, slot, block, &given)?;
        let next = unset(&text, &given)
            .filter(|_| verdict == Verdict::NeedsValue && names.len() + 1 < MAX_STARTS);
        let Some(name) = next else {
            return Ok((verdict, text, names));
        };
        given.insert(name.to_owned(), stand_in()?);
        names.push(name.to_owned());
    }
}

/// Starts `lg serve` on `config` in a fresh home, with a stand-in for each
/// variable that it asks for.
///
/// # Errors
///
/// Returns an error with the message of `lg` when it does not start.
pub fn starts(root: &Path, lg: &Path, config: &str) -> Result<()> {
    let block = Block {
        line: 1,
        heading: String::new(),
        text: config.to_owned(),
    };
    let (verdict, text, _) = follow(root, lg, BUILD_SLOT + 1, &block)?;
    if verdict != Verdict::Starts {
        bail!("it did not start: {text}");
    }
    Ok(())
}

/// Serves each block of `readme` and writes the outcomes to `log`. Returns
/// the table of the blocks that stop, with a count of each verdict, and the
/// number of blocks that leave the reader stuck.
///
/// # Errors
///
/// Returns an error when `lg` does not build or the README has no block.
pub fn run(
    root: &Path,
    readme: &str,
    features: Option<&str>,
    log: &mut String,
) -> Result<(String, usize)> {
    let blocks = blocks(readme);
    if blocks.is_empty() {
        bail!("README.md has no `toml` block");
    }
    let lg = build(root, features)?;
    let mut table = String::from(
        "| README.md | section | values given | lg serve | message |\n|---|---|---|---|---|\n",
    );
    let mut verdicts = Vec::new();
    writeln!(log, "## the config blocks")?;
    for (slot, block) in (BUILD_SLOT + 1..).zip(&blocks) {
        let (verdict, text, given) = follow(root, &lg, slot, block)?;
        verdicts.push(verdict);
        let label = verdict.label();
        let given = given.join(" ");
        writeln!(log, "README.md:{} [{given}] {label}", block.line)?;
        for line in text.lines() {
            writeln!(log, "  | {line}")?;
        }
        if verdict != Verdict::Starts {
            let first = text.lines().next().unwrap_or("").replace('|', "\\|");
            writeln!(
                table,
                "| {} | {} | {given} | {label} | `{first}` |",
                block.line, block.heading
            )?;
        }
    }
    let count = |verdict| verdicts.iter().filter(|&&found| found == verdict).count();
    writeln!(
        table,
        "{} config blocks: {} start, {} need a value of yours, {} name the setting, {} name the build command, {} stuck",
        blocks.len(),
        count(Verdict::Starts),
        count(Verdict::NeedsValue),
        count(Verdict::NamesSetting),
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
                "error: the backend runs only on macOS. On linux, use `backend = \"process\"`",
                Verdict::NamesSetting,
            ),
            (
                "error: San Mateo does not run: add a [san_mateo] section",
                Verdict::NamesSetting,
            ),
            (
                "error: `backend = \"seatbelt\"` runs only on macOS",
                Verdict::Stuck,
            ),
            (
                "error: a config must name its `owner`, not USER",
                Verdict::Stuck,
            ),
        ] {
            assert_eq!(Verdict::of_stop(message), verdict, "{message}");
        }
    }

    #[test]
    fn the_run_sets_the_first_variable_that_is_not_set_yet() {
        let message = "error: set LG_A_KEY, or `LG_B_KEY`, for /etc/x";
        let mut given = BTreeMap::new();
        assert_eq!(unset(message, &given), Some("LG_A_KEY"));
        given.insert(String::from("LG_A_KEY"), String::from("x"));
        assert_eq!(unset(message, &given), Some("LG_B_KEY"));
        given.insert(String::from("LG_B_KEY"), String::from("x"));
        assert_eq!(unset(message, &given), None);
    }
}
