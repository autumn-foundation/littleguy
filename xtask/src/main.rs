//! `cargo xtask`: the automation entry point of littleguy.
//!
//! Every CI gate runs through this binary. The alias in `.cargo/config.toml`
//! maps `cargo xtask <command>` to `cargo run -p xtask -- <command>`.
//! `cargo xtask --help` lists each command from its doc comment. Do not
//! add a shell script: add a command here.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use smop::prelude::*;

mod ablation;
mod boundary;
mod chains;
mod ci_times;
mod clones;
mod container;
mod deps;
mod drift;
mod features;
mod labels;
mod mirror;
mod onramp;
mod profile;
mod proof_table;
mod release;
mod reruns;
mod roadmap;
mod runner;
mod sql;
mod store_seam;
mod unused;
mod verus;

/// Repository automation for littleguy.
#[derive(Debug, Parser)]
#[command(name = "xtask", about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// The commands of `cargo xtask`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Check the format of every crate.
    Fmt,
    /// Run clippy on every target with warnings denied.
    Clippy,
    /// Prepare a CI runner host. Each step uses sudo and runs only in CI.
    #[command(subcommand)]
    Runner(Runner),
    /// Run every test of the workspace, without `littleguy-brain`.
    Test,
    /// Run clippy and the tests of `littleguy-brain`, the warehouse of the
    /// Elder Brain. It builds `DuckDB`, a large C++ library, so no other
    /// command builds that crate. CI runs it in a job of its own.
    Brain,
    /// Measure line coverage and fail under the bound.
    Coverage(CoverageArgs),
    /// Verify the Verus proofs in `formal/verus`.
    Verus,
    /// Check that each Verus mirror body matches the Rust kernel that it
    /// mirrors. `cargo xtask verus` proves the mirror; this checks that the
    /// mirror is the kernel. Then check that `formal/verus/README.md` lists
    /// each proof.
    Mirror,
    /// Run clippy on each crate with no features, each feature alone and
    /// all features, then its tests with no features.
    Features(FeaturesArgs),
    /// Check that `docs/features.md` matches the manifests.
    FeatureDocs(FeatureDocsArgs),
    /// Check that `docs/config/lg-config.schema.json` matches the config
    /// types. The test suite checks it too.
    ConfigSchema(FeatureDocsArgs),
    /// Check that a change adds no line to `crates/` that names zerg or a
    /// Sprite. Every part of littleguy runs with no control plane.
    Boundary(boundary::BoundaryArgs),
    /// Build `lg` with all features, and start it on
    /// `docs/config/laptop.toml` with no control plane. Then it runs code in a
    /// checkout on the sandbox of this system. CI runs it on macOS.
    Laptop,
    /// Build the image of `compose.yaml` and check that its container can
    /// run code. Needs docker. CI does not run it.
    Container,
    /// Run fmt and every repository check, then clippy and test. The
    /// pre-push gate.
    Ci,
    /// Read the last green runs of `ci.yml` from GitHub, and print the time
    /// of each job and how often it found its build cache. Needs `gh`. CI
    /// does not run it.
    CiTimes(ci_times::CiTimesArgs),
    /// Check the roadmap entries and the ADR names, then print the roadmap
    /// table from `docs/roadmap/`.
    Roadmap,
    /// Check that each `LG_` environment variable that the docs name is in
    /// the code, and each config key that the live docs name is in the
    /// schema of `lg.toml`. A page that names a dropped name fails. So does
    /// a page that gives a cargo feature the wrong default.
    Drift,
    /// Check that no list of `README.md` repeats a bullet label.
    Labels,
    /// Build the release `lg` for `x86_64` Linux into `dist/`, with its
    /// SHA-256. The release workflow publishes both.
    Dist,
    /// Build the release `lg.exe` for `x86_64` Windows into `dist/`, with
    /// its SHA-256. The release workflow runs it on Windows.
    DistWindows,
    /// Test the crates that `lg` runs on Windows, and run `lg serve` there.
    /// CI runs it on Windows. It also runs on Linux.
    Windows,
    /// Build the release `lg-acp` for this machine into `dist/`, with its
    /// SHA-256. The release workflow runs it on Linux, macOS and Windows.
    DistAcp,
    /// Build the release `lg-brain`, the server of the Elder Brain, for
    /// `x86_64` Linux into `dist/`, with its SHA-256.
    DistBrain,
    /// Publish `dist/` as a GitHub release: a push to `main` replaces the
    /// `edge` prerelease, and a `v*` tag makes its release. CI only.
    Release,
    /// Add `dist/` to the release of the same commit, for a build that ends
    /// after `release`. It adds nothing when a newer build replaced `edge`.
    /// CI only.
    ReleaseAdd,
    /// Follow the README `Try it` block and the `lg.toml.example` header
    /// in a fresh home, and log each step. Then start `lg serve` on each
    /// `toml` block of the README. CI does not run it.
    Onramp(onramp::OnrampArgs),
    /// Profile the benches or a running daemon under valgrind, or the SQL
    /// of a running daemon. Only `sql` runs with no valgrind. CI does not
    /// run it.
    #[command(subcommand)]
    Profile(Profile),
    /// Compare the base config with one variant per `--set` on Harbor
    /// tasks, and write a table per key to `docs/harness-ablations/`. The
    /// owner pays for it, so it stops at the cost estimate until `--yes`.
    /// CI does not run it.
    HarnessAblation(ablation::AblationArgs),
    /// Print the dependency ledger of `Cargo.lock`: the packages, their
    /// sources, and each crate locked at more than one version. A change
    /// to the graph states it before and after.
    Deps,
    /// Check that shipped code uses each entry of `[dependencies]`, by the
    /// lint of the compiler. An entry that only a test uses belongs in
    /// `[dev-dependencies]`. `cargo xtask brain` checks `littleguy-brain`.
    UnusedDeps,
    /// Build the test binaries once and run each of them N times, in order
    /// or shuffled, and report each test that failed with its rate and the
    /// place of each panic. It never retries. CI does not run it.
    Reruns(reruns::RerunsArgs),
    /// Report the runs of tokens that repeat across the Rust sources,
    /// ranked by duplicated mass. A refactor that merges copies cites it.
    /// CI does not run it.
    Clones(clones::ClonesArgs),
}

/// The runs of `cargo xtask profile`.
#[derive(Debug, Subcommand)]
enum Profile {
    /// Run the gungraun benches under callgrind, and other tools on request.
    Bench(profile::BenchArgs),
    /// Run `lg serve` under one valgrind tool, send it messages, and stop it.
    Daemon(profile::DaemonArgs),
    /// Run ops that search the code beside a long reflex log, with no
    /// valgrind, and report their SQL counters.
    Reflexes(sql::code_search::ReflexesArgs),
    /// Run `lg serve` with no valgrind, fill a long history, and report
    /// the SQL counters of the owner reads of it.
    Sql(sql::SqlArgs),
}

/// The steps of `cargo xtask runner`.
#[derive(Debug, Subcommand)]
enum Runner {
    /// Let an unprivileged process make a user namespace, for the private
    /// files of the sandbox (ADR 0064).
    AllowUserns,
}

/// Arguments of `cargo xtask features`.
#[derive(Debug, Args)]
struct FeaturesArgs {
    /// Run only part K of N of the jobs, such as `2/3`. CI runs each part
    /// in a job of its own. With no shard, every job runs.
    #[arg(long, default_value = "1/1")]
    shard: features::Shard,
}

/// Arguments of `cargo xtask feature-docs` and `cargo xtask config-schema`.
#[derive(Debug, Args)]
struct FeatureDocsArgs {
    /// Render the generated file instead of checking it.
    #[arg(long)]
    write: bool,
}

/// Arguments of `cargo xtask coverage`.
#[derive(Debug, Args)]
struct CoverageArgs {
    /// The lowest line coverage that passes, in percent.
    #[arg(long, default_value_t = 85)]
    fail_under: u8,
}

/// The repository root: the parent of this crate's manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn cargo(args: &[&str]) -> Result<()> {
    sh::cargo().args(args).dir(repo_root()).echo().run()
}

fn fmt() -> Result<()> {
    cargo(&["fmt", "--all", "--check"])
}

/// The crate of the Elder Brain. It builds `DuckDB`, a large C++ library, so
/// the commands of the workspace leave it out, and `cargo xtask brain` runs
/// its gates (ADR `the-elder-brain`).
pub const BRAIN: &str = "littleguy-brain";

fn clippy() -> Result<()> {
    cargo(&[
        "clippy",
        "--workspace",
        "--exclude",
        BRAIN,
        "--all-targets",
        "--all-features",
        "--locked",
        "--",
        "-D",
        "warnings",
    ])
}

/// Runs the tests. A slow query plan fails them (ADR sql-profiling).
fn test() -> Result<()> {
    sh::cargo()
        .args(["test", "--workspace", "--exclude", BRAIN])
        .args(["--all-features", "--locked"])
        .dir(repo_root())
        .env("LG_SQL_STRICT", "1")
        .echo()
        .run()
}

/// Clippy and the tests of the Elder Brain.
fn brain() -> Result<()> {
    cargo(&[
        "clippy",
        "-p",
        BRAIN,
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ])?;
    unused::check(&repo_root(), unused::Scope::Only(BRAIN))?;
    cargo(&["test", "-p", BRAIN, "--locked"])
}

/// The arguments of the coverage run. The xtask crate is excluded: it drives
/// tools, and its tests would need those tools installed. [`BRAIN`] is
/// excluded for its C++ build. Every feature is on, so each integration
/// counts.
fn coverage_args(fail_under: u8) -> Vec<String> {
    [
        "llvm-cov",
        "--workspace",
        "--exclude",
        "xtask",
        "--exclude",
        BRAIN,
        "--all-features",
        "--locked",
        "--fail-under-lines",
    ]
    .iter()
    .map(ToString::to_string)
    .chain(std::iter::once(fail_under.to_string()))
    .collect()
}

fn coverage(args: &CoverageArgs) -> Result<()> {
    path::which("cargo-llvm-cov")
        .context("install cargo-llvm-cov: `cargo install cargo-llvm-cov --locked`")?;
    sh::cargo()
        .args(coverage_args(args.fail_under))
        .dir(repo_root())
        .echo()
        .run()
}

/// The target of the release binary. zerg installs it on each Sprite.
const DIST_TARGET: &str = "x86_64-unknown-linux-gnu";

/// The target of the release binary for Windows (ADR `lg-runs-on-windows`).
const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";

/// The name of the release binary for `target`, and of its SHA-256 file
/// with `.sha256`.
fn dist_name(target: &str) -> String {
    format!("lg-{target}{}", exe_of(target))
}

/// The end of the name of a program for `target`: `.exe` on Windows.
fn exe_of(target: &str) -> &'static str {
    if target.contains("windows") {
        ".exe"
    } else {
        ""
    }
}

/// Runs the tests of the Windows build. The repository checks and clippy
/// run on Linux, where every test runs too. The build has no debug info
/// and links with the linker of Rust: the linker of MSVC writes a large
/// debug file for each test binary, and took the first run past 50 minutes.
fn windows() -> Result<()> {
    sh::cargo()
        .args([
            "test",
            "--workspace",
            "--exclude",
            "xtask",
            "--exclude",
            BRAIN,
            "--features",
            "littleguy/full",
            "--locked",
            "--no-fail-fast",
        ])
        .dir(repo_root())
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "rust-lld")
        .echo()
        .run()
}

/// The features of the release binary. zerg installs one binary on every
/// Sprite, and a config section turns each part on, so the release builds
/// every integration. A section of a missing feature stops `lg serve`.
const DIST_FEATURES: &str = "full";

/// The cargo arguments that build the release binary.
const fn dist_args(target: &str) -> [&str; 11] {
    [
        "build",
        "--release",
        "--locked",
        "-p",
        "littleguy",
        "--bin",
        "lg",
        "--features",
        DIST_FEATURES,
        "--target",
        target,
    ]
}

/// Builds the release `lg` for `target` into `dist/`, and writes its
/// SHA-256 beside it in the format of `sha256sum`. zerg checks the binary
/// against it before it runs it (zerg ADR 0009).
fn dist_lg(target: &str) -> Result<()> {
    let root = repo_root();
    // The binary names its commit on each span, so the index of an owner
    // finds the code that ran (zerg ADR `runtime-in-the-index`).
    let revision = sh::cmd("git")
        .args(["rev-parse", "HEAD"])
        .dir(&root)
        .output()?;
    sh::cargo()
        .args(dist_args(target))
        .dir(&root)
        .env("LG_GIT_REVISION", revision.trim())
        .echo()
        .run()?;
    let out = root.join("dist");
    fs::create_dir_all(&out)?;
    let name = dist_name(target);
    let built = root
        .join("target")
        .join(target)
        .join("release")
        .join(format!("lg{}", exe_of(target)));
    ship(&built, &out, &name)
}

/// Copies the program `built` to `name` in the folder `out`, and writes its
/// SHA-256 beside it.
fn ship(built: &Path, out: &Path, name: &str) -> Result<()> {
    std::fs::copy(built, out.join(name)).with_context(|| format!("copying {}", built.display()))?;
    let bytes = std::fs::read(out.join(name))?;
    fs::write_string(
        out.join(format!("{name}.sha256")),
        sha256_line(&bytes, name),
    )?;
    Ok(())
}

/// Builds the `lg` for Windows (see [`dist_lg`]).
fn dist_windows() -> Result<()> {
    dist_lg(WINDOWS_TARGET)
}

/// Builds the `lg` for Linux (see [`dist_lg`]), with the config schema
/// beside it.
fn dist() -> Result<()> {
    dist_lg(DIST_TARGET)?;
    let root = repo_root();
    let out = root.join("dist");
    std::fs::copy(root.join(CONFIG_SCHEMA), out.join("lg-config.schema.json"))
        .with_context(|| format!("copying {CONFIG_SCHEMA}"))?;
    Ok(())
}

/// The name of the release `lg-acp` for `target`, with `.exe` on Windows.
fn acp_name(target: &str) -> String {
    format!("lg-acp-{target}{}", exe_of(target))
}

/// The target triple of the toolchain on this machine.
fn host_target() -> Result<String> {
    let version = sh::cmd("rustc").arg("-vV").output()?;
    version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(|host| host.trim().to_owned())
        .context("rustc -vV names no host")
}

/// The SHA-256 line of `bytes` named `name`, as `sha256sum` writes it.
fn sha256_line(bytes: &[u8], name: &str) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let digest = sha2::Sha256::digest(bytes);
    let mut line = String::with_capacity(digest.len() * 2 + name.len() + 3);
    for byte in digest {
        let _ = write!(line, "{byte:02x}");
    }
    let _ = writeln!(line, "  {name}");
    line
}

/// Builds the release `lg-acp` for this machine into `dist/`, with its
/// SHA-256 beside it. The bridge runs where the editor runs, so each
/// runner of the release workflow builds its own (ADR
/// `the-assistant-in-an-editor`).
fn dist_acp() -> Result<()> {
    let root = repo_root();
    cargo(&[
        "build",
        "--release",
        "--locked",
        "-p",
        "littleguy-acp",
        "--features",
        "zerg",
        "--bin",
        "lg-acp",
    ])?;
    let target = host_target()?;
    let built = root
        .join("target")
        .join("release")
        .join(format!("lg-acp{}", exe_of(&target)));
    let out = root.join("dist");
    fs::create_dir_all(&out)?;
    ship(&built, &out, &acp_name(&target))
}

/// The cargo arguments that build the release `lg-brain`.
const fn dist_brain_args() -> [&'static str; 9] {
    [
        "build",
        "--release",
        "--locked",
        "-p",
        BRAIN,
        "--bin",
        "lg-brain",
        "--target",
        DIST_TARGET,
    ]
}

/// Builds the release `lg-brain` into `dist/`, with its SHA-256 beside it.
/// zerg installs it on the Sprite of the Elder Brain of an owner (zerg ADR
/// `the-elder-brain`).
fn dist_brain() -> Result<()> {
    let root = repo_root();
    cargo(&dist_brain_args())?;
    let built = root
        .join("target")
        .join(DIST_TARGET)
        .join("release")
        .join("lg-brain");
    let out = root.join("dist");
    fs::create_dir_all(&out)?;
    let name = format!("lg-brain-{DIST_TARGET}");
    let bytes = std::fs::read(&built).with_context(|| format!("reading {}", built.display()))?;
    std::fs::copy(&built, out.join(&name))
        .with_context(|| format!("copying {}", built.display()))?;
    fs::write_string(
        out.join(format!("{name}.sha256")),
        sha256_line(&bytes, &name),
    )?;
    Ok(())
}

/// The committed JSON Schema of `lg.toml`. zerg renders its config form
/// from it, so the release ships it beside the binary.
const CONFIG_SCHEMA: &str = "docs/config/lg-config.schema.json";

/// The test that compares the committed schema with the config types. With
/// `LG_WRITE_SCHEMA` set, it writes the file instead.
const CONFIG_SCHEMA_TEST: &str = "config::schema::tests::the_committed_schema_is_current";

/// Checks the committed schema of `lg.toml`, or with `write`, renders it.
fn config_schema(write: bool) -> Result<()> {
    let mut command = sh::cargo()
        .args([
            "test",
            "-p",
            "littleguy-core",
            "--lib",
            "--",
            "--exact",
            CONFIG_SCHEMA_TEST,
        ])
        .dir(repo_root())
        .echo();
    if write {
        command = command.env("LG_WRITE_SCHEMA", "1");
    }
    command.run()
}

fn run(command: &Command) -> Result<()> {
    match command {
        Command::Fmt => fmt(),
        Command::Clippy => clippy(),
        Command::Runner(Runner::AllowUserns) => runner::allow_userns(),
        Command::Test => test(),
        Command::Brain => brain(),
        Command::Coverage(args) => coverage(args),
        Command::Verus => verus::check(&repo_root()),
        Command::Mirror => {
            // Run both checks, so that one failure does not hide the other.
            let bodies = mirror::check(&repo_root());
            let table = proof_table::check(&repo_root());
            bodies.and(table)
        }
        Command::Features(args) => features::check(&repo_root(), args.shard),
        Command::FeatureDocs(args) => features::docs(&repo_root(), args.write),
        Command::ConfigSchema(args) => config_schema(args.write),
        Command::Boundary(args) => boundary::check(&repo_root(), args),
        Command::Laptop => boundary::laptop(&repo_root()),
        Command::Container => container::check(&repo_root()),
        Command::Dist => dist(),
        Command::DistWindows => dist_windows(),
        Command::Windows => windows(),
        Command::DistAcp => dist_acp(),
        Command::DistBrain => dist_brain(),
        Command::Release => release::publish(&repo_root()),
        Command::ReleaseAdd => release::add(&repo_root()),
        Command::Profile(Profile::Bench(args)) => profile::bench(&repo_root(), args),
        Command::Profile(Profile::Daemon(args)) => profile::daemon(&repo_root(), args),
        Command::Profile(Profile::Reflexes(args)) => sql::code_search::run(&repo_root(), args),
        Command::Profile(Profile::Sql(args)) => sql::run(&repo_root(), args),
        Command::Roadmap => roadmap::print(&repo_root()),
        Command::Deps => deps::print(&repo_root()),
        Command::UnusedDeps => unused::check(&repo_root(), unused::Scope::Without(BRAIN)),
        Command::Drift => drift::check(&repo_root()),
        Command::Labels => labels::check(&repo_root()),
        Command::HarnessAblation(args) => ablation::run(args),
        Command::Reruns(args) => reruns::run(&repo_root(), args),
        Command::Clones(args) => clones::run(&repo_root(), args),
        Command::Onramp(args) => onramp::run(&repo_root(), args),
        Command::CiTimes(args) => ci_times::run(args),
        Command::Ci => {
            fmt()?;
            features::docs(&repo_root(), false)?;
            roadmap::check(&repo_root())?;
            drift::check(&repo_root())?;
            labels::check(&repo_root())?;
            mirror::check(&repo_root())?;
            proof_table::check(&repo_root())?;
            store_seam::check(&repo_root())?;
            boundary::check(
                &repo_root(),
                &boundary::BoundaryArgs {
                    base: String::from("origin/main"),
                },
            )?;
            chains::check(&repo_root())?;
            clippy()?;
            unused::check(&repo_root(), unused::Scope::Without(BRAIN))?;
            test()
        }
    }
}

fn main() -> ExitCode {
    match run(&Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some agents read only `AGENTS.md`, so a rule that lands in `CLAUDE.md`
    /// alone is lost to them.
    #[test]
    fn claude_md_only_imports_agents_md() {
        let text = std::fs::read_to_string(repo_root().join("CLAUDE.md")).unwrap();
        assert!(text.lines().any(|line| line == "@AGENTS.md"), "no import");
        let rules: Vec<&str> = text
            .lines()
            .filter(|line| {
                ["##", "- ", "* ", "|", "```"]
                    .iter()
                    .any(|start| line.trim_start().starts_with(start))
            })
            .collect();
        assert!(rules.is_empty(), "move these to AGENTS.md: {rules:?}");
    }

    #[test]
    fn the_root_holds_the_workspace_manifest() {
        assert!(repo_root().join("Cargo.toml").is_file());
        assert!(repo_root().join("xtask").is_dir());
    }

    #[test]
    fn coverage_passes_its_bound_and_skips_xtask() {
        let args = coverage_args(85);
        assert_eq!(args.last().map(String::as_str), Some("85"));
        assert!(args.windows(2).any(|pair| pair == ["--exclude", "xtask"]));
        assert!(args.windows(2).any(|pair| pair == ["--exclude", BRAIN]));
        assert!(args.iter().any(|arg| arg == "--all-features"));
    }

    #[test]
    fn the_release_builds_every_integration_for_linux_and_windows() {
        for target in [DIST_TARGET, WINDOWS_TARGET] {
            let args = dist_args(target);
            assert!(args.windows(2).any(|pair| pair == ["--features", "full"]));
            assert!(args.windows(2).any(|pair| pair == ["--target", target]));
            assert!(args.contains(&"--locked"));
        }
        assert_eq!(dist_name(DIST_TARGET), "lg-x86_64-unknown-linux-gnu");
        assert_eq!(dist_name(WINDOWS_TARGET), "lg-x86_64-pc-windows-msvc.exe");
    }

    #[test]
    fn a_shipped_program_has_its_sha256_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let built = dir.path().join("lg.exe");
        std::fs::write(&built, "abc").unwrap();
        ship(&built, dir.path(), "lg-here.exe").unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("lg-here.exe")).unwrap(),
            b"abc"
        );
        let sum = std::fs::read_to_string(dir.path().join("lg-here.exe.sha256")).unwrap();
        assert_eq!(sum, sha256_line(b"abc", "lg-here.exe"));
    }

    #[test]
    fn the_elder_brain_ships_as_its_own_binary() {
        let args = dist_brain_args();
        assert!(args.windows(2).any(|pair| pair == ["-p", BRAIN]));
        assert!(args.windows(2).any(|pair| pair == ["--bin", "lg-brain"]));
        assert!(args.contains(&DIST_TARGET) && args.contains(&"--locked"));
        assert!(
            !dist_args(DIST_TARGET).contains(&BRAIN),
            "`lg` holds no DuckDB"
        );
    }

    #[test]
    fn the_editor_bridge_ships_for_each_machine() {
        assert_eq!(
            acp_name("x86_64-pc-windows-msvc"),
            "lg-acp-x86_64-pc-windows-msvc.exe"
        );
        assert_eq!(
            acp_name("aarch64-apple-darwin"),
            "lg-acp-aarch64-apple-darwin"
        );
        assert_eq!(
            sha256_line(b"abc", "lg-acp"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  lg-acp\n"
        );
    }

    #[test]
    fn the_cli_parses_every_command() {
        for name in [
            "fmt",
            "clippy",
            "test",
            "verus",
            "mirror",
            "ci",
            "coverage",
            "features",
            "feature-docs",
            "config-schema",
            "container",
            "roadmap",
            "drift",
            "labels",
            "onramp",
            "dist-acp",
            "dist-windows",
            "windows",
            "dist-brain",
            "brain",
            "ci-times",
        ] {
            assert!(Cli::try_parse_from(["xtask", name]).is_ok(), "{name}");
        }
        for words in [
            &["xtask", "profile", "bench"][..],
            &[
                "xtask", "profile", "bench", "--tool", "dhat", "--tool", "memcheck", "pages",
            ],
            &[
                "xtask",
                "profile",
                "bench",
                "--baseline",
                "main",
                "--fail-over",
                "2",
            ],
            &[
                "xtask",
                "profile",
                "daemon",
                "--tool",
                "memcheck",
                "--messages",
                "3",
            ],
            &["xtask", "runner", "allow-userns"],
        ] {
            assert!(Cli::try_parse_from(words).is_ok(), "{words:?}");
        }
        let cli = Cli::try_parse_from(["xtask", "coverage", "--fail-under", "90"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Coverage(CoverageArgs { fail_under: 90 })
        ));
    }
}
