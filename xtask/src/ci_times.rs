//! What a pull request waits on: the time and the build cache of each CI job.
//!
//! `cargo xtask ci-times` reads the last green runs of `ci.yml` from
//! GitHub. For each job it prints the median and the longest time, and how
//! often the job found a full cache, a part of one, or none. The longest
//! job of a run is what its author waits on.
//!
//! A cache that a job finds can still hold a build that the job cannot
//! use. Such a job takes as long with a cache as with none, so the report
//! also prints the median time of each cache result.

use std::collections::BTreeMap;
use std::thread;

use smop::prelude::*;

/// Arguments of `cargo xtask ci-times`.
#[derive(Debug, Args)]
pub struct CiTimesArgs {
    /// How many green runs to read, at most 100.
    #[arg(long, default_value_t = 20)]
    runs: u8,
    /// Read only the runs of this branch.
    #[arg(long)]
    branch: Option<String>,
    /// The repository, as `owner/name`.
    #[arg(long, default_value = "autumn-foundation/littleguy")]
    repo: String,
}

/// How many logs `gh` reads at once.
const READERS: usize = 8;

/// What the cache step of a job found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Cache {
    /// The cache of this exact `Cargo.lock`.
    Full,
    /// The cache of another `Cargo.lock`.
    Part,
    /// No cache.
    Miss,
}

impl Cache {
    const ALL: [Self; 3] = [Self::Full, Self::Part, Self::Miss];

    const fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Part => "part",
            Self::Miss => "miss",
        }
    }

    /// Reads the lines that `Swatinem/rust-cache` logs. `None` when the job
    /// has no cache step.
    fn of_log(log: &str) -> Option<Self> {
        if log.contains("No cache found.") {
            Some(Self::Miss)
        } else if log.contains("full match: true") {
            Some(Self::Full)
        } else if log.contains("full match: false") {
            Some(Self::Part)
        } else {
            None
        }
    }
}

/// The id of a run of a workflow on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RunId(u64);

/// The id of one job of a run on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JobId(u64);

/// One job of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Job {
    run: RunId,
    id: JobId,
    seconds: u64,
    name: String,
    cache: Option<Cache>,
}

/// The fields of a job that [`Job::parse`] reads, one job per line.
const JOB_FIELDS: &str = r#".jobs[] | select(.conclusion == "success") | [.run_id, .id, (.completed_at | fromdate) - (.started_at | fromdate), .name] | @tsv"#;

impl Job {
    fn parse(line: &str) -> Result<Self> {
        let mut fields = line.splitn(4, '\t');
        let mut next = || fields.next().context("a job line has four fields");
        Ok(Self {
            run: RunId(next()?.parse()?),
            id: JobId(next()?.parse()?),
            seconds: next()?.parse()?,
            name: next()?.to_owned(),
            cache: None,
        })
    }
}

/// The middle value, or the lower of the two middle values.
fn median(mut values: Vec<u64>) -> Option<u64> {
    values.sort_unstable();
    values.get(values.len().checked_sub(1)? / 2).copied()
}

/// `seconds` as minutes with one decimal, or `-`.
fn minutes(seconds: Option<u64>) -> String {
    seconds.map_or_else(
        || String::from("-"),
        |seconds| {
            let tenths = (seconds + 3) / 6;
            format!("{}.{}", tenths / 10, tenths % 10)
        },
    )
}

/// The report of `jobs`: one row per job name, then the longest jobs.
fn report(jobs: &[Job]) -> String {
    let mut names: BTreeMap<&str, Vec<&Job>> = BTreeMap::new();
    let mut runs: BTreeMap<RunId, &Job> = BTreeMap::new();
    for job in jobs {
        names.entry(&job.name).or_default().push(job);
        let longest = runs.entry(job.run).or_insert(job);
        if job.seconds > longest.seconds {
            *longest = job;
        }
    }
    let mut lines = vec![
        String::from("| Job | Runs | Median min | Max min | Full | Part | Miss | Waited on |"),
        String::from("|---|---|---|---|---|---|---|---|"),
    ];
    for (name, of_name) in &names {
        let seconds = of_name.iter().map(|job| job.seconds);
        let cells = Cache::ALL.map(|cache| {
            let with: Vec<u64> = of_name
                .iter()
                .filter(|job| job.cache == Some(cache))
                .map(|job| job.seconds)
                .collect();
            format!("{} ({} min)", with.len(), minutes(median(with)))
        });
        let waited = runs.values().filter(|job| job.name == *name).count();
        lines.push(format!(
            "| {name} | {} | {} | {} | {} | {waited} |",
            of_name.len(),
            minutes(median(seconds.clone().collect())),
            minutes(seconds.max()),
            cells.join(" | "),
        ));
    }
    let count = |cache| jobs.iter().filter(|job| job.cache == Some(cache)).count();
    let longest = median(runs.values().map(|job| job.seconds).collect());
    lines.push(String::new());
    lines.push(format!(
        "{} runs. The longest job of a run takes {} min (median).",
        runs.len(),
        minutes(longest)
    ));
    lines.push(format!(
        "Caches: {}.",
        Cache::ALL
            .map(|cache| format!("{} {}", count(cache), cache.name()))
            .join(", ")
    ));
    lines.join("\n")
}

fn gh(path: &str, jq: Option<&str>) -> Result<String> {
    let mut command = sh::cmd("gh").args(["api", path]);
    if let Some(jq) = jq {
        command = command.args(["--jq", jq]);
    }
    command.output()
}

/// Reads the green runs that `args` asks for, and prints their report.
pub fn run(args: &CiTimesArgs) -> Result<()> {
    let base = format!("repos/{}/actions", args.repo);
    let branch = args
        .branch
        .as_ref()
        .map_or_else(String::new, |branch| format!("&branch={branch}"));
    let runs = gh(
        &format!(
            "{base}/workflows/ci.yml/runs?status=success&per_page={}{branch}",
            args.runs
        ),
        Some(".workflow_runs[].id"),
    )?;
    let mut jobs = Vec::new();
    for id in runs.lines() {
        let lines = gh(
            &format!("{base}/runs/{id}/jobs?per_page=100"),
            Some(JOB_FIELDS),
        )?;
        for line in lines.lines() {
            jobs.push(Job::parse(line)?);
        }
    }
    ensure!(!jobs.is_empty(), "no green run of ci.yml matches");
    for some in jobs.chunks_mut(READERS) {
        thread::scope(|scope| {
            let readers: Vec<_> = some
                .iter_mut()
                .map(|job| {
                    let path = format!("{base}/jobs/{}/logs", job.id.0);
                    scope.spawn(move || -> Result<()> {
                        job.cache = Cache::of_log(&gh(&path, None)?);
                        Ok(())
                    })
                })
                .collect();
            readers.into_iter().try_for_each(|reader| {
                reader
                    .join()
                    .unwrap_or_else(|_| bail!("a reader of a log panicked"))
            })
        })?;
    }
    println!("{}", report(&jobs));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const HIT: &str = r#"Restored from cache key "v0-rust-test-Linux" full match: "#;

    #[test]
    fn a_log_tells_what_the_cache_step_found() {
        assert_eq!(
            Cache::of_log("... Restoring cache ...\nNo cache found.\n"),
            Some(Cache::Miss)
        );
        assert_eq!(Cache::of_log(&format!("{HIT}true.")), Some(Cache::Full));
        assert_eq!(Cache::of_log(&format!("{HIT}false.")), Some(Cache::Part));
        assert_eq!(Cache::of_log("no step"), None);
    }

    #[test]
    fn a_job_line_keeps_the_spaces_of_its_name() {
        let job = Job::parse("7\t9\t61\tFeature matrix (1/3)").unwrap();
        assert_eq!((job.run, job.id, job.seconds), (RunId(7), JobId(9), 61));
        assert_eq!(job.name, "Feature matrix (1/3)");
        assert!(Job::parse("7\t9").is_err());
    }

    #[test]
    fn the_median_and_the_minutes_round_as_documented() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![9, 1, 5]), Some(5));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(2));
        assert_eq!(minutes(Some(90)), "1.5");
        assert_eq!(minutes(Some(3599)), "60.0");
        assert_eq!(minutes(None), "-");
    }

    #[test]
    fn the_report_names_the_job_that_each_run_waits_on() {
        let job = |run, seconds, name: &str, cache| Job {
            run: RunId(run),
            id: JobId(1),
            seconds,
            name: name.to_owned(),
            cache: Some(cache),
        };
        let text = report(&[
            job(1, 120, "Tests", Cache::Full),
            job(1, 600, "Brain", Cache::Miss),
            job(2, 300, "Tests", Cache::Miss),
            job(2, 60, "Brain", Cache::Full),
        ]);
        assert!(
            text.contains(
                "| Brain | 2 | 1.0 | 10.0 | 1 (1.0 min) | 0 (- min) | 1 (10.0 min) | 1 |"
            ),
            "{text}"
        );
        assert!(
            text.contains("2 runs. The longest job of a run takes 5.0 min"),
            "{text}"
        );
        assert!(text.contains("Caches: 2 full, 0 part, 2 miss."), "{text}");
    }

    /// The cache steps of a workflow: the lines from each `rust-cache` use
    /// to the next step.
    fn cache_steps(text: &str) -> Vec<String> {
        let mut steps: Vec<String> = Vec::new();
        let mut open = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with("- ") {
                open = line.starts_with("- uses: Swatinem/rust-cache@");
                if open {
                    steps.push(String::new());
                }
            }
            if let Some(step) = steps.last_mut().filter(|_| open) {
                step.push_str(line);
                step.push('\n');
            }
        }
        steps
    }

    fn workflow(name: &str) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.github/workflows");
        std::fs::read_to_string(root.join(name)).unwrap()
    }

    /// GitHub keeps 10 GB of caches for the repository, and drops the
    /// oldest. A cache that a pull request saves serves only that pull
    /// request, and it pushes out the caches of `main` that serve them all.
    #[test]
    fn only_main_saves_the_caches_of_ci() {
        let steps = cache_steps(&workflow("ci.yml"));
        assert!(steps.len() >= 6, "{steps:?}");
        for step in steps {
            assert!(
                step.contains("save-if: ${{ github.ref == 'refs/heads/main' "),
                "{step}"
            );
        }
    }

    /// The key of a cache has the id of its job, and not the name of its
    /// workflow. `brain` and `windows` are jobs of the release too, and a
    /// release build is of no use to a test.
    #[test]
    fn no_cache_of_ci_shares_a_key_with_the_release() {
        for step in cache_steps(&workflow("ci.yml")) {
            assert!(step.contains("prefix-key: v0-ci\n"), "{step}");
        }
        for name in ["release.yml", "release-linux.yml"] {
            assert!(!workflow(name).contains("v0-ci"), "{name}");
        }
    }

    /// The three shards share one cache, so one of them saves it. With no
    /// rule, the shard that ends first wins.
    #[test]
    fn one_shard_of_the_matrix_saves_its_cache() {
        let text = workflow("ci.yml");
        let (_, features) = text.split_once("\n  features:\n").unwrap();
        let step = cache_steps(features).remove(0);
        assert!(step.contains("matrix.shard == 3 }}\n"), "{step}");
    }

    /// cargo compiles a crate again when the linker changes. So the build of
    /// `xtask` and the build that it starts name the same one.
    #[test]
    fn the_windows_job_builds_xtask_with_the_linker_of_its_tests() {
        let main = include_str!("main.rs");
        assert!(main.contains(r#""CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "rust-lld""#));
        let text = workflow("ci.yml");
        assert!(text.contains("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER: rust-lld\n"));
    }
}
