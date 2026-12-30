//! `lg-lint`: the linter of agent prompts on the command line.

use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use littleguy_lint::{Diagnostic, Kind, PromptBundle, Severity, compare, lint};

/// The exit status when the reader of the output is gone, as in
/// `lg-lint check . | head -1`. It is the one that `lg` uses: 128 and the
/// number of SIGPIPE.
const READER_GONE: u8 = 141;

/// Find structure, cache and safety bugs in agent prompts. It calls no
/// model.
#[derive(Debug, Parser)]
#[command(name = "lg-lint", version, about)]
struct Cli {
    /// How to print the findings.
    #[arg(long, value_enum, default_value_t = Format::Text, global = true)]
    format: Format,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    /// Lines for a person.
    Text,
    /// One JSON array.
    Json,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check prompt files, captured requests and folders. Exits with 1
    /// when a finding is an error.
    Check(CheckArgs),
    /// Check two captured requests of one conversation for changes that
    /// break the provider cache.
    Compare {
        /// The earlier request, as a bundle in JSON.
        first: PathBuf,
        /// The later request, as a bundle in JSON.
        second: PathBuf,
    },
}

#[derive(Debug, Args)]
struct CheckArgs {
    /// Files or folders. A folder gives each `SKILL.md`, `AGENTS.md` and
    /// `CLAUDE.md` in it, with the `skills` of a hidden folder such as
    /// `.claude`. A `.json` file is a bundle.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Read each text file as this kind, whatever its name says.
    #[arg(long = "as", value_enum)]
    kind: Option<TextKind>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TextKind {
    /// A system prompt.
    Charter,
    /// An `AGENTS.md` or `CLAUDE.md`.
    Project,
    /// A `SKILL.md`.
    Skill,
}

impl From<TextKind> for Kind {
    fn from(kind: TextKind) -> Self {
        match kind {
            TextKind::Charter => Self::Charter,
            TextKind::Project => Self::Project,
            TextKind::Skill => Self::Skill,
        }
    }
}

/// The kind that the name of a file says.
fn kind_of(path: &Path) -> Option<Kind> {
    match path.file_name()?.to_str()? {
        "SKILL.md" => Some(Kind::Skill),
        "AGENTS.md" | "CLAUDE.md" => Some(Kind::Project),
        _ => None,
    }
}

/// Adds the prompt files under `dir` to `files`, in name order. It skips
/// `target`, and follows no link. A hidden folder, such as `.claude`, gives
/// its own files and its `skills` folder: the rest can hold a whole copy of
/// the repository, such as `.claude/worktrees`. A folder that the command
/// line names is never hidden.
fn walk(dir: &Path, is_hidden: bool, files: &mut Vec<PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    let mut entries = entries.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let (path, kind) = (entry.path(), entry.file_type()?);
        let name = entry.file_name();
        let is_skipped = name == "target" || (is_hidden && name != "skills");
        if kind.is_dir() && !is_skipped {
            walk(&path, name.to_string_lossy().starts_with('.'), files)?;
        } else if kind.is_file() && kind_of(&path).is_some() {
            files.push(path);
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn bundle(path: &Path) -> Result<PromptBundle> {
    serde_json::from_str(&read(path)?)
        .with_context(|| format!("{} is not a prompt bundle", path.display()))
}

fn check(args: &CheckArgs) -> Result<Vec<Diagnostic>> {
    let mut files = Vec::new();
    for path in &args.paths {
        if path.is_dir() {
            walk(path, false, &mut files)?;
        } else {
            files.push(path.clone());
        }
    }
    if files.is_empty() {
        bail!("no prompt file found");
    }
    let mut found = Vec::new();
    for path in files {
        let is_bundle = path
            .extension()
            .is_some_and(|extension| extension == "json");
        let bundle = if is_bundle {
            bundle(&path)?
        } else {
            let kind = args.kind.map(Kind::from).or_else(|| kind_of(&path));
            let kind = kind.unwrap_or(Kind::Charter);
            PromptBundle::of_text(kind, &path.display().to_string(), &read(&path)?)
        };
        found.extend(lint(&bundle));
    }
    Ok(found)
}

/// What the command prints for `found`.
fn render(format: Format, found: &[Diagnostic]) -> Result<String> {
    Ok(match format {
        Format::Json => format!("{}\n", serde_json::to_string_pretty(found)?),
        Format::Text => {
            let errors = errors(found);
            let total = format!("{errors} errors, {} warnings\n", found.len() - errors);
            let mut lines: Vec<String> = found.iter().map(ToString::to_string).collect();
            lines.push(total);
            lines.join("\n")
        }
    })
}

fn errors(found: &[Diagnostic]) -> usize {
    let is_error = |finding: &&Diagnostic| finding.severity == Severity::Error;
    found.iter().filter(is_error).count()
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let found = match &cli.command {
        Command::Check(args) => check(args),
        Command::Compare { first, second } => {
            bundle(first).and_then(|first| Ok(compare(&first, &bundle(second)?)))
        }
    };
    let found = match found {
        Ok(found) => found,
        Err(error) => {
            eprintln!("lg-lint: {error:#}");
            return Ok(ExitCode::from(2));
        }
    };
    let mut out = std::io::stdout().lock();
    let text = render(cli.format, &found)?;
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {
            return Ok(ExitCode::from(READER_GONE));
        }
        written => written.context("writing the output")?,
    }
    Ok(ExitCode::from(u8::from(errors(&found) > 0)))
}
