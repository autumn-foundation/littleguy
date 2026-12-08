//! `cargo xtask onramp`: the clean-room run of the first-run journey.
//!
//! It reads the first `sh` block under `## Try it` in `README.md` and runs
//! each line as written, from the repository root, in a fresh data and
//! config home. A line that ends in ` &` runs in the background, as a shell
//! runs it. A `# ` line right after a command is the output that the README
//! promises, and the run checks it.
//!
//! Then it follows the header of `lg.toml.example`: it copies the example
//! into the config home and runs the block again.
//!
//! Each step goes to `target/onramp/onramp.log` with its exit code, its time
//! and its output. The summary counts the steps, the failures and the
//! seconds. The run fails when any step fails.

use std::fmt::Write as _;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use smop::prelude::*;

/// Arguments of `cargo xtask onramp`.
#[derive(Debug, Args)]
pub struct OnrampArgs {
    /// How many fresh runs of each journey.
    #[arg(long, default_value_t = 1)]
    pub runs: u32,
}

/// One command of a README block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The words of the command, quotes removed.
    pub argv: Vec<String>,
    /// The line as the README writes it.
    pub line: String,
    /// The line ends in ` &`, so the command runs in the background.
    pub background: bool,
    /// The output that the README shows under the command.
    pub expect: Option<String>,
}

/// The lines of the first `sh` block under `heading` in `markdown`.
#[must_use]
pub fn block_under<'a>(markdown: &'a str, heading: &str) -> Vec<&'a str> {
    let mut lines = markdown.lines().skip_while(|line| line.trim() != heading);
    // Skip to the fence that opens the block.
    let _ = lines.by_ref().find(|line| line.trim() == "```sh");
    lines.take_while(|line| line.trim() != "```").collect()
}

/// The steps of a block: one per command, with the output a `# ` line
/// after it promises.
///
/// # Errors
///
/// Returns an error when a line has an open quote.
pub fn steps(block: &[&str]) -> Result<Vec<Step>> {
    let mut steps: Vec<Step> = Vec::new();
    for raw in block {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(said) = line.strip_prefix("# ") {
            if let Some(last) = steps.last_mut() {
                last.expect = Some(said.to_owned());
            }
            continue;
        }
        let (command, background) = line
            .strip_suffix(" &")
            .map_or((line, false), |command| (command.trim_end(), true));
        steps.push(Step {
            argv: words(command)?,
            line: line.to_owned(),
            background,
            expect: None,
        });
    }
    Ok(steps)
}

/// The words of `command`, split on spaces, with single and double quotes
/// removed. A README line needs no more of the shell.
///
/// # Errors
///
/// Returns an error when a quote stays open.
pub fn words(command: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    for c in command.chars() {
        match (quote, c) {
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (Some(open), c) if c == open => quote = None,
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (_, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        bail!("an open quote in `{command}`");
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

/// The outcome of one step.
#[derive(Debug)]
struct Outcome {
    line: String,
    ok: bool,
    millis: u128,
    note: String,
}

/// A command in the background. Drop stops it, so a failed run leaves no
/// process behind. `cargo run` replaces itself with the program, so the
/// signal reaches `lg`.
struct Background {
    child: Child,
}

impl Drop for Background {
    fn drop(&mut self) {
        // The process can be gone already, and a drop cannot fail.
        let _ = Process::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A fresh home for one run: its own data and config folders.
struct Home {
    dir: PathBuf,
    deviations: Vec<String>,
}

impl Home {
    fn new(run: u32) -> Result<Self> {
        // A short path keeps the socket under the 108 bytes of a Unix
        // socket address.
        let dir = std::env::temp_dir().join(format!("onramp-{}-{run}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).context("clearing the last onramp home")?;
        }
        fs::create_dir_all(&dir)?;
        let mut deviations = vec![format!(
            "XDG_CONFIG_HOME and XDG_DATA_HOME point under {}, so the run does not touch your own ~/.config or ~/.local/share",
            dir.display()
        )];
        if std::env::var_os("USER").is_none() {
            deviations.push(String::from(
                "USER is not set here, so the run sets USER=onramp",
            ));
        }
        Ok(Self { dir, deviations })
    }

    fn config(&self) -> PathBuf {
        self.dir.join("config")
    }

    /// The command of `step`, with the environment of a fresh shell that
    /// has never run `lg`. An `LG_*` variable of this shell would change
    /// the run, so the environment starts empty.
    fn command(&self, root: &Path, step: &Step) -> Result<Process> {
        let (program, args) = step
            .argv
            .split_first()
            .with_context(|| format!("an empty command: `{}`", step.line))?;
        let mut command = Process::new(program);
        command.args(args).current_dir(root).env_clear();
        for name in [
            "PATH",
            "HOME",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "RUSTUP_TOOLCHAIN",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .env(
                "USER",
                std::env::var_os("USER").unwrap_or_else(|| "onramp".into()),
            )
            .env("XDG_CONFIG_HOME", self.config())
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("RUST_LOG", "warn");
        Ok(command)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // A leftover temp folder is harmless, and a drop cannot fail.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Runs `steps` in `home` and logs each one to `log`.
fn follow(root: &Path, home: &Home, steps: &[Step], log: &mut String) -> Result<Vec<Outcome>> {
    let mut background = Vec::new();
    let mut outcomes = Vec::new();
    for step in steps {
        let mut command = home.command(root, step)?;
        let started = Instant::now();
        writeln!(log, "$ {}", step.line)?;
        if step.background {
            let out = home.dir.join(format!("bg-{}.log", background.len()));
            command
                .stdin(Stdio::null())
                .stdout(File::create(&out)?)
                .stderr(File::create(&out)?);
            let child = command
                .spawn()
                .with_context(|| format!("starting `{}`", step.line))?;
            background.push((Background { child }, out, step.line.clone()));
            writeln!(log, "  (in the background)")?;
            continue;
        }
        let output = command
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running `{}`", step.line))?;
        let millis = started.elapsed().as_millis();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut note = String::new();
        let mut ok = output.status.success();
        if !ok {
            note = format!("{}: {}", output.status, last_line(&stderr));
        } else if let Some(expect) = &step.expect
            && stdout.trim() != expect.trim()
        {
            ok = false;
            note = format!("printed `{}`, the README shows `{expect}`", stdout.trim());
        }
        writeln!(log, "  exit {} after {millis} ms", output.status)?;
        for line in stdout.lines().chain(stderr.lines()) {
            writeln!(log, "  | {line}")?;
        }
        outcomes.push(Outcome {
            line: step.line.clone(),
            ok,
            millis,
            note,
        });
    }
    for (mut job, out, line) in background {
        let alive = job.child.try_wait()?.is_none();
        let text = std::fs::read_to_string(&out).unwrap_or_default();
        writeln!(log, "  [background `{line}`] running at the end: {alive}")?;
        if !alive {
            let note = format!("exited early: {}", last_line(&text));
            outcomes.push(Outcome {
                line,
                ok: false,
                millis: 0,
                note,
            });
        }
        drop(job);
    }
    Ok(outcomes)
}

/// The last line of `text` that is not blank.
fn last_line(text: &str) -> &str {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
}

/// Follows the README and the config example `args.runs` times each, and
/// writes the log to `target/onramp/onramp.log`.
///
/// # Errors
///
/// Returns an error when a step fails or the README has no `Try it` block.
pub fn run(root: &Path, args: &OnrampArgs) -> Result<()> {
    let readme = fs::read_string(root.join("README.md"))?;
    let steps = steps(&block_under(&readme, "## Try it"))?;
    if steps.is_empty() {
        bail!("README.md has no `sh` block under `## Try it`");
    }
    let example = root.join("lg.toml.example");
    let mut log = String::new();
    let mut table = Vec::new();
    let all = Instant::now();
    for run in 1..=args.runs {
        for journey in ["readme", "config"] {
            let home = Home::new(run)?;
            writeln!(log, "## journey {journey}, run {run}")?;
            if journey == "config" {
                // The header of lg.toml.example says to copy it to
                // ~/.config/littleguy/lg.toml. Here ~/.config is the
                // fresh config home.
                writeln!(log, "$ mkdir -p ~/.config/littleguy")?;
                writeln!(log, "$ cp lg.toml.example ~/.config/littleguy/lg.toml")?;
                let dir = home.config().join("littleguy");
                fs::create_dir_all(&dir)?;
                std::fs::copy(&example, dir.join("lg.toml")).context("copying the example")?;
            }
            for deviation in &home.deviations {
                writeln!(log, "  deviation: {deviation}")?;
            }
            let started = Instant::now();
            let outcomes = follow(root, &home, &steps, &mut log)?;
            let seconds = started.elapsed().as_secs_f64();
            let copied = usize::from(journey == "config") * 2;
            table.push((journey, run, copied + steps.len(), outcomes, seconds));
        }
    }
    let target = root.join("target").join("onramp");
    fs::create_dir_all(&target)?;
    let path = target.join("onramp.log");
    fs::write_string(&path, &log)?;

    let mut failed = 0;
    println!("| journey | run | steps | failed | seconds | first failure |");
    println!("|---|---|---|---|---|---|");
    for (journey, run, count, outcomes, seconds) in &table {
        let failures: Vec<&Outcome> = outcomes.iter().filter(|outcome| !outcome.ok).collect();
        failed += failures.len();
        let first = failures.first().map_or_else(String::new, |outcome| {
            format!(
                "`{}` ({} ms): {}",
                outcome.line, outcome.millis, outcome.note
            )
        });
        println!(
            "| {journey} | {run} | {count} | {} | {seconds:.1} | {first} |",
            failures.len()
        );
    }
    println!(
        "{} runs in {:.1}s; the log is {}",
        table.len(),
        all.elapsed().as_secs_f64(),
        path.display()
    );
    if failed > 0 {
        bail!("{failed} steps of the first-run journey failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_drop_quotes_and_keep_their_spaces() {
        assert_eq!(
            words("cargo run --bin lg -- chat \"hello there\" 'x'").unwrap(),
            [
                "cargo",
                "run",
                "--bin",
                "lg",
                "--",
                "chat",
                "hello there",
                "x"
            ]
        );
        assert!(words("lg chat \"open").is_err());
        assert_eq!(words("lg chat \"\"").unwrap(), ["lg", "chat", ""]);
    }

    #[test]
    fn a_block_ends_at_its_fence_and_skips_other_sections() {
        let markdown =
            "# x\n```sh\nnot this\n```\n## Try it\n\ntext\n```sh\na &\nb\n# out\n```\nc\n";
        let block = block_under(markdown, "## Try it");
        assert_eq!(block, ["a &", "b", "# out"]);
        let steps = steps(&block).unwrap();
        assert_eq!(steps.len(), 2);
        assert!(steps[0].background);
        assert_eq!(steps[0].argv, ["a"]);
        assert_eq!(steps[0].expect, None);
        assert_eq!(steps[1].expect.as_deref(), Some("out"));
    }

    /// The journey that the run follows is the README as it stands. A
    /// change to the block changes the run, and this test reads it.
    #[test]
    fn the_readme_try_it_block_starts_a_daemon_and_chats() {
        let readme = std::fs::read_to_string(crate::repo_root().join("README.md")).unwrap();
        let steps = steps(&block_under(&readme, "## Try it")).unwrap();
        assert!(steps.iter().any(|step| step.background));
        assert!(
            steps
                .iter()
                .any(|step| step.argv.contains(&String::from("chat")) && step.expect.is_some())
        );
    }
}
