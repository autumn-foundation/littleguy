//! The steps of a mutant run on a project Sprite (ADR
//! `mutants-run-in-shards`).
//!
//! `lg` keeps the commits, so [`prepare`](SpriteShards::prepare) sends the
//! two trees of the run as a git bundle. They go to a folder beside the work
//! tree, so the run never sees an edit of the agent, and the agent never
//! waits for the run. Each arm keeps its build folder there, so a later
//! shard and a later run build only what changed.
//!
//! Each step is a job of zerg with a key of its own. A key starts once, so
//! `lg` finds the job of a step again after a restart. The scripts read only
//! numbers, commits and base64 text from `lg`, so no name of the repository
//! reaches the shell.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::BoxFuture;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use littleguy_core::Project;
use littleguy_core::mutant_plan::{self, ArmReport, ChangedLines};
use littleguy_core::mutant_tests::{Target, TestFile, Written, crate_of};
use littleguy_stores::mutant_runs::MutantRun;
use tokio::time::Instant;

use super::Projects;
use super::git::{Git, TempIndex};
use super::sprite::SYNCED;
use super::zerg::{JobSeen, MAX_RUN_STREAM, RunCall, Zerg, ZergError};
use crate::mutants::{ArmStep, Prepared, Shards, StepError, Steps};

/// The bytes of the bundle in one call. zerg takes 1 MiB of code, and base64
/// makes three bytes four.
const CHUNK: usize = 700_000;

/// The most bytes of a bundle. A branch that adds more is not measured.
const MAX_BUNDLE: u64 = 64 << 20;

/// The bytes of one read of the mutant list. An answer keeps
/// [`MAX_RUN_STREAM`] bytes, so a page counts bytes and not lines: 500 names
/// of `autumn-harvest` passed that bound. A letter that the end of a page
/// cuts comes back up to three bytes long, so a page takes half.
const PAGE_BYTES: usize = MAX_RUN_STREAM / 2;

/// The most mutants of a list. The sample reads all of them. A cut list
/// gives a sample of its first files only, so the bound is far over the
/// largest crate that was measured, which has 46,000.
const MAX_LISTED: usize = 200_000;

/// The wall clock of a short call, in seconds.
const CALL_SECS: u64 = 240;

/// The wall clock of the prepare step, in seconds. A first one installs the
/// mutant tool and downloads each crate.
const PREPARE_SECS: u64 = 3_600;

/// The most seconds that a step waits for the lock of the folder. A job that
/// `lg` left behind ends by then.
const LOCK_SECS: u64 = 900;

/// What a step gets past its limit: the lock, the wait for memory, the
/// checkout and the end of the tool.
const STEP_GRACE: u64 = LOCK_SECS + 600 + 300;

/// The end of a script that did not get the lock.
const LOCKED: i32 = 93;

/// The end of a script that found no prepared folder. A restore of a
/// checkpoint can take it.
const UNPREPARED: i32 = 92;

/// The end of a script whose tool ran out of time.
const LATE: i32 = 91;

/// The end of a script whose build took the memory of the Sprite.
const NO_MEMORY: i32 = 94;

/// The end of a script whose arm does not build.
const NO_BUILD: i32 = 95;

/// The end of a script whose build has none of the tests.
const NO_TEST: i32 = 96;

/// The last line of a script whose build has only a part of the tests.
const ABSENT: &str = "lg-mutants: some tests of the branch are not in this build";

/// Where the kernel says how much memory is free.
const MEMINFO: &str = "/proc/meminfo";

/// The refs of the two trees in the bundle.
const NEW_REF: &str = "refs/lg/mutants/new";
const OLD_REF: &str = "refs/lg/mutants/old";

/// The start of each script: the folder, its lock, and git with no hook.
///
/// The run is background work, so it is the first to give up the processor
/// and the memory. The code of the agent on this Sprite goes first.
const HEAD: &str = r#"set -u
{ echo 1000 >/proc/self/oom_score_adj; } 2>/dev/null
renice -n 19 -p $$ >/dev/null 2>&1
work=$PWD
home=$(dirname -- "$work")/.lg-mutants
mkdir -p -- "$home" || exit 1
g() { git -c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.symlinks=false "$@"; }
take() {
  exec 9>"$home/lock"
  flock -w "$lock_secs" 9 || { echo "another mutant step still runs" >&2; exit 93; }
}
put() {
  mkdir -p -- "$home/$1" || return 1
  (
    export GIT_DIR="$home/git" GIT_WORK_TREE="$home/$1" GIT_INDEX_FILE="$home/$1.index"
    cd -- "$home/$1" && g read-tree --reset -u "$2" && g checkout-index -a -f -q && g clean -ffdxq
  )
}
"#;

/// Prepares the folder: `$chunks` parts of the bundle, the commits `$new`
/// and `$old`, and `$config`, the tool config of the list.
///
/// The git folder borrows the objects of the work tree, so the bundle holds
/// only what the branch adds.
const PREPARE: &str = r#"take
rm -rf -- "$home/ready" "$home/list.txt" "$home/out-new" "$home/out-old"
if ! cargo mutants --version >/dev/null 2>&1; then
  (cd -- "$home" && cargo install --locked --jobs 2 "cargo-mutants@$tool") 9>&- || {
    echo "cargo-mutants did not install" >&2
    exit 90
  }
fi
[ -d "$home/git" ] || g init -q --bare "$home/git" || exit 1
mkdir -p -- "$home/git/objects/info" || exit 1
printf '%s\n' "$work/.git/objects" >"$home/git/objects/info/alternates"
n=0
: >"$home/bundle"
while [ "$n" -lt "$chunks" ]; do
  cat -- "$home/part.$n" >>"$home/bundle" || exit 1
  n=$((n + 1))
done
rm -f -- "$home"/part.*
g --git-dir "$home/git" fetch -q --no-tags "$home/bundle" "+refs/lg/mutants/*:refs/lg/mutants/*" || exit 1
rm -f -- "$home/bundle"
put new "$new" && put old "$old" || exit 1
printf '%s' "$config" | base64 -d >"$home/list.toml" || exit 1
cd -- "$home/new" || exit 1
CARGO_TERM_COLOR=never cargo fetch --locked 9>&- || echo "cargo fetch failed; the build goes on with the crates that are here" >&2
CARGO_TERM_COLOR=never cargo mutants --list --config "$home/list.toml" >"$home/list.txt" 9>&- || {
  echo "cargo mutants --list failed" >&2
  exit 1
}
: >"$home/ready"
"#;

/// Finds the tests of the step in the test binaries, and runs the tool with
/// only those. Its words are the folder `$out`, 1 for a build without default
/// features, and more words for the tool.
///
/// The path of a test in its binary is not in its file, so the list of the
/// binary gives it. Only a test of the wanted module counts, with or without
/// `_tests` at the end of its name, or one with no module when its file can be
/// the root of a binary. Another file can have a test of the same name, and its
/// outcome would say nothing of the branch. The build of the list is the build
/// of the baseline, so it costs no second one.
const FIND: &str = r#"set -u
out=$1 small=$2
shift 2
pick=()
while IFS= read -r word; do pick+=("$word"); done <"$out/target"
[ "$small" -eq 0 ] || pick+=(--no-default-features)
cargo test "${pick[@]}" -- --list >"$out/all" || exit 95
: >"$out/absent"
awk -v absent="$out/absent" '
  NR == FNR { if (sub(/: test$/, "")) path[++n] = $0; next }
  {
    hit = 0
    for (i = 1; i <= n; i++) {
      count = split(path[i], part, "::")
      # A test with cases, such as one of rstest, is a module of them.
      at = part[count] == $3 ? count : (count > 1 && part[count - 1] == $3 ? count - 1 : 0)
      if (!at) continue
      good = $2 && (at == 1 || (at == 2 && part[1] == "tests"))
      for (j = 1; j < at; j++) if (part[j] == $1 || part[j] == $1 "_tests") good = 1
      if (good) { print path[i]; hit = 1 }
    }
    if (!hit) print $3 >>absent
  }
' "$out/all" "$out/tests" | grep -E '^[A-Za-z0-9_:]+$' | sort -u >"$out/found"
[ -s "$out/found" ] || { echo "no test of the branch is in this build" >&2; exit 96; }
{
  printf 'additional_cargo_test_args = ["--", "--exact"'
  while IFS= read -r name; do printf ', "%s"' "$name"; done <"$out/found"
  echo ']'
} >>"$out/run.toml"
exec cargo mutants --in-place --no-shuffle --baseline run "$@" --config "$out/run.toml" --output "$out"
"#;

/// Runs one shard in the arm `$arm`, whose tree is `$tree`, for `$limit`
/// seconds at most.
///
/// `--in-place` changes the tree of the arm, so each step puts it back
/// first. Only a file that differs gets a new time, so cargo builds only
/// that. The baseline runs in each shard: a shard can reach a package whose
/// tests no earlier one ran.
///
/// `cargo mutants` starts each build in a process group of its own, which a
/// kill of this script does not reach. A SIGINT makes the tool end its build
/// and keep the outcomes so far. Bash starts a background command with SIGINT
/// ignored, so the script first puts it back. The tool has a session of its
/// own, so the end of the job does not kill it before it did that. A tool
/// that still runs after two minutes is killed with its whole session.
///
/// `$lines` is each line of a mutant of the shard, as `file:line`. The script
/// makes a diff of them, because the tool does not apply the names in the
/// config to each kind of mutant (see [`mutant_plan::lines_of`]). `$small` is
/// 1 for a build without default features. `$tests` and `$target` are for
/// [`FIND`]. With `$until_kill` at 1, the tool also stops at its first kill.
///
/// A build can take all the memory of the Sprite. The Sprite then answers
/// nothing and restarts, which also ends the jobs of the agent. So the
/// script reads the free memory each second, and kills the tool when less
/// than an eighth is left. It starts no build while less than a quarter is
/// free, for ten minutes at most: a build of the agent can hold the rest.
/// Each new low goes to the log at once, so a job that a restart ended still
/// shows it. A read starts no program, because a start can hang when no
/// memory is free.
///
/// A restart can also cut a file that the disk did not hold yet. Cargo takes
/// that file for a good one, so each later build of the arm fails. So the
/// file `whole-$arm` says that the last build ended and is on the disk. A
/// step that does not find it drops the build folder of the arm.
const ARM: &str = r#"take
total=0 free=0 low=0
memory() {
  local key kb _
  while read -r key kb _; do
    case $key in
      MemTotal:) total=$((kb / 1024)) ;;
      MemAvailable:) free=$((kb / 1024)); break ;;
    esac
  done 2>/dev/null <"$meminfo"
  if [ "$low" -eq 0 ] || [ "$free" -le $((low - total / 16)) ]; then
    low=$free
    echo "memory: $free of $total MB free"
  fi
}
[ -e "$home/ready" ] || { echo "the mutant folder is not prepared" >&2; exit 92; }
put "$arm" "$tree" || { echo "the tree of the arm did not check out" >&2; exit 92; }
out="$home/out-$arm"
rm -rf -- "$out" && mkdir -p -- "$out" || exit 1
printf '%s' "$config" | base64 -d >"$out/run.toml" || exit 1
printf '%s' "$lines" | base64 -d >"$out/lines" || exit 1
printf '%s' "$tests" | base64 -d >"$out/tests" || exit 1
printf '%s' "$target" | base64 -d >"$out/target" || exit 1
printf '%s' "$find" | base64 -d >"$out/find.sh" || exit 1
export CARGO_NET_OFFLINE=true CARGO_TERM_COLOR=never
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_TARGET_DIR="$home/target-$arm"
export CARGO_BUILD_JOBS="$jobs" RUST_TEST_THREADS="$threads"
[ "$jobs" -gt 1 ] || export CARGO_INCREMENTAL=0
cd -- "$home/$arm" || exit 1
only=()
if [ -s "$out/lines" ]; then
  while IFS= read -r at; do
    file=${at%:*} line=${at##*:}
    printf -- '--- a/%s\n+++ b/%s\n@@ -%d,0 +%d,1 @@\n+%s\n' \
      "$file" "$file" $((line - 1)) "$line" "$(sed -n "${line}p" -- "$file")"
  done <"$out/lines" >"$out/only.diff"
  only=(--in-diff "$out/only.diff")
fi
[ "$small" -eq 0 ] || only+=(--no-default-features)
waited=0
memory
while [ "$free" -lt $((total / 4)) ] && [ "$waited" -lt 600 ]; do
  sleep 5
  waited=$((waited + 5))
  memory
done
[ -e "$home/whole-$arm" ] || rm -rf -- "$CARGO_TARGET_DIR"
rm -f -- "$home/whole-$arm" && sync -- "$home"
(
  trap - INT
  exec setsid bash "$out/find.sh" "$out" "$small" "${only[@]}"
) >"$out/run.log" 2>&1 9>&- &
tool=$!
late=
end=$((SECONDS + limit))
stop() { kill -INT -- "-$tool" 2>/dev/null || kill -INT "$tool" 2>/dev/null; }
trap 'late=stopped; end=$SECONDS; stop' TERM INT HUP
full=
while kill -0 "$tool" 2>/dev/null; do
  memory
  if [ "$free" -lt $((total / 8)) ]; then
    full="$free of $total MB were free"
    pkill -KILL -s "$tool" 2>/dev/null
    kill -KILL "$tool" 2>/dev/null
    break
  fi
  if [ -z "$late" ] && [ "$SECONDS" -ge "$end" ]; then
    late=late
    stop
  fi
  if [ -z "$late" ] && [ "$until_kill" -eq 1 ] && [ -s "$out/mutants.out/caught.txt" ]; then
    late=enough end=$SECONDS
    stop
  fi
  if [ -n "$late" ] && [ "$SECONDS" -ge $((end + 120)) ]; then
    pkill -KILL -s "$tool" 2>/dev/null
    kill -KILL "$tool" 2>/dev/null
  fi
  sleep 1
done
wait "$tool"
code=$?
sync -f -- "$home" && : >"$home/whole-$arm"
tail -n 12 -- "$out/run.log"
if [ "$code" -eq 4 ]; then tail -n 30 -- "$out/mutants.out/log/baseline.log" 2>/dev/null; fi
if [ -z "$full" ] && { [ "$code" -eq 4 ] || [ "$code" -eq 95 ]; } &&
  grep -qsF "signal: 9, SIGKILL" "$out/run.log" "$out/mutants.out/log/baseline.log"; then
  full="the kernel ended a compiler"
fi
if [ -n "$full" ]; then
  echo "the build took the memory of the project Sprite: $full"
  exit 94
fi
[ ! -s "$out/absent" ] || echo "$absent"
[ -z "$late" ] || exit 91
exit "$code"
"#;

/// How many tests of a step run at once. After the first step that ran out of
/// memory, the cause can be the build or the tests, so one runs at a time.
/// That did not help a small step, so there the cause is the build.
const fn test_threads(step: &ArmStep<'_>) -> u8 {
    if step.frugal && !step.small { 1 } else { 4 }
}

/// Whether a run of `cargo mutants` that ended with `code` wrote its
/// outcome file. 0: all caught. 2: some missed. 3: some timed out. 4: the
/// baseline failed.
const fn wrote_outcomes(code: i32) -> bool {
    matches!(code, 0 | 2..=4)
}

/// The last lines of `text`, for a reason.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(12)..].join("\n")
}

/// The pace of the polls.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// The first pause. Each later one doubles, up to `most`.
    pub first: Duration,
    /// The longest pause. zerg ends a job with no poll for ten minutes.
    pub most: Duration,
    /// How long zerg may give no answer before the run waits.
    pub give_up: Duration,
}

/// The pace of a real run.
pub const PACE: Pace = Pace {
    first: Duration::from_secs(2),
    most: Duration::from_secs(30),
    give_up: Duration::from_mins(8),
};

/// Why zerg failed a call: a refusal that stays, or no answer for now.
fn failed(error: &ZergError) -> StepError {
    match error.status() {
        Some(status) if status < 500 && !matches!(status, 408 | 409 | 429) => {
            StepError::Refused(error.to_string())
        }
        _ => StepError::Away(error.to_string()),
    }
}

/// The steps of mutant runs through zerg.
#[derive(Debug, Clone)]
pub struct SpriteShards {
    /// The project tools, with the client of zerg.
    pub projects: Arc<Projects>,
    /// The pace of the polls.
    pub pace: Pace,
    /// The file that says how much memory is free.
    pub meminfo: &'static str,
}

impl SpriteShards {
    fn zerg(&self) -> Result<&Zerg, StepError> {
        self.projects
            .zerg()
            .map_err(|error| StepError::Refused(error.to_string()))
    }

    fn project(&self, run: &MutantRun) -> Result<Project, StepError> {
        self.projects
            .project(&run.project)
            .cloned()
            .map_err(|error| StepError::Refused(error.to_string()))
    }

    /// Runs the short `code` under `key`, and returns its stdout.
    async fn call(&self, project: &str, key: &str, code: &str) -> Result<String, StepError> {
        let call = RunCall {
            key,
            runtime: "bash",
            code,
            timeout_secs: CALL_SECS,
        };
        let ran = self
            .zerg()?
            .run(project, &call)
            .await
            .map_err(|error| failed(&error))?;
        if ran.exit != 0 {
            let why = last_lines(&ran.stderr);
            return Err(StepError::Failed(format!("exit {}: {why}", ran.exit)));
        }
        if ran.cut {
            return Err(StepError::Failed(String::from("an answer was too long")));
        }
        Ok(ran.stdout)
    }

    /// Runs `code` as the job `key` to its end. A job that started before a
    /// restart of `lg` goes on.
    async fn job(
        &self,
        project: &str,
        key: &str,
        code: &str,
        secs: u64,
        alive: &(dyn Fn() -> bool + Sync),
    ) -> Result<JobSeen, StepError> {
        let zerg = self.zerg()?;
        let call = RunCall {
            key,
            runtime: "bash",
            code,
            timeout_secs: secs,
        };
        zerg.start(project, &call)
            .await
            .map_err(|error| failed(&error))?;
        let mut pause = self.pace.first;
        let mut answered = Instant::now();
        loop {
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(self.pace.most);
            if !alive() {
                if let Err(error) = zerg.stop(project, key).await {
                    // zerg ends a job that nobody polls.
                    tracing::warn!(%error, "a mutant step did not stop");
                }
                return Err(StepError::Superseded);
            }
            match zerg.poll(project, key).await {
                Ok(seen) if seen.state == "ended" => return ended(seen),
                Ok(_) => answered = Instant::now(),
                Err(error) => {
                    let why = failed(&error);
                    if matches!(why, StepError::Refused(_))
                        || answered.elapsed() >= self.pace.give_up
                    {
                        return Err(why);
                    }
                }
            }
        }
    }

    /// Sends `bundle` in parts. Returns how many.
    async fn send(&self, project: &str, key: &str, bundle: &Path) -> Result<usize, StepError> {
        let bytes = tokio::fs::read(bundle)
            .await
            .map_err(|e| StepError::Failed(format!("the bundle does not read: {e}")))?;
        let mut sent = 0;
        for part in bytes.chunks(CHUNK) {
            let code = format!(
                "{HEAD}base64 -d >\"$home/part.{sent}\" <<'LG_END'\n{}\nLG_END\n",
                STANDARD.encode(part)
            );
            self.call(project, &format!("{key}:part:{sent}"), &code)
                .await?;
            sent += 1;
        }
        Ok(sent)
    }

    /// The names of the list that the prepare step wrote.
    ///
    /// Each page starts at a line and holds [`PAGE_BYTES`] at most, so its
    /// end can cut a name. The next page reads that name again.
    async fn names(&self, project: &str, key: &str) -> Result<Vec<String>, StepError> {
        let mut names = Vec::new();
        loop {
            let from = names.len() + 1;
            // The redirect fails when the list is gone. A `tail` in a pipe
            // would hide that, and the list would look empty.
            let code = format!(
                "{HEAD}exec <\"$home/list.txt\" || exit 1\n\
                 tail -n +{from} | head -c {PAGE_BYTES}\n"
            );
            let page = self
                .call(project, &format!("{key}:list:{from}"), &code)
                .await?;
            let last = page.len() < PAGE_BYTES;
            let end = if last {
                page.len()
            } else {
                page.rfind('\n').map(|at| at + 1).ok_or_else(|| {
                    StepError::Failed(format!(
                        "the name of mutant {from} is longer than {PAGE_BYTES} bytes"
                    ))
                })?
            };
            names.extend(page[..end].lines().map(str::to_owned));
            // A sample of a prefix would leave the later files out of the
            // gate.
            if names.len() > MAX_LISTED {
                return Err(StepError::Refused(format!(
                    "more than {MAX_LISTED} mutants listed; refusing to sample a partial list"
                )));
            }
            if last {
                return Ok(names);
            }
        }
    }

    async fn prepared(
        &self,
        run: &MutantRun,
        key: &str,
        alive: &(dyn Fn() -> bool + Sync),
    ) -> Result<Prepared, StepError> {
        let project = self.project(run)?;
        let git = self.projects.shared_git(&project);
        commit(&run.head)?;
        let (written, target, old_target) =
            tests_of(&git, run).await.map_err(StepError::Refused)?;
        if written.is_empty() {
            return Err(StepError::Refused(String::from(
                "the branch adds or edits no test function that runs",
            )));
        }
        let (old, bundle) = bundle_of(&git, run).await.map_err(StepError::Refused)?;
        let chunks = self.send(&project.name, key, bundle.path()).await?;
        drop(bundle);
        let config = STANDARD.encode(mutant_plan::tool_config(&run.files, None));
        let new = commit(&run.head)?;
        let code = format!(
            "lock_secs={LOCK_SECS} chunks={chunks} new={new} old={old} config={config} \
             tool={}\n{HEAD}{PREPARE}",
            crate::mutants::TOOL_VERSION
        );
        let seen = self
            .job(
                &project.name,
                &format!("{key}:job"),
                &code,
                PREPARE_SECS,
                alive,
            )
            .await?;
        match seen.exit {
            Some(0) => {}
            Some(code) => {
                return Err(StepError::Failed(format!(
                    "the prepare step ended with {code}: {}",
                    last_lines(&seen.tail)
                )));
            }
            None => return Err(StepError::Failed(String::from("the prepare step was lost"))),
        }
        let names = self.names(&project.name, key).await?;
        Ok(Prepared {
            names,
            changed: changed_lines(&git, run).await,
            written,
            target,
            old_target,
            old,
        })
    }

    async fn ran(
        &self,
        run: &MutantRun,
        key: &str,
        step: &ArmStep<'_>,
        alive: &(dyn Fn() -> bool + Sync),
    ) -> Result<ArmReport, StepError> {
        let project = self.project(run)?;
        let config = STANDARD.encode(mutant_plan::tool_config(
            &run.files,
            Some((step.names, step.target)),
        ));
        let lines = mutant_plan::lines_of(step.names)
            .unwrap_or_default()
            .iter()
            .fold(String::new(), |mut text, (file, line)| {
                let _ = writeln!(text, "{file}:{line}");
                text
            });
        let tests = step.tests.iter().fold(String::new(), |mut text, test| {
            let module = test.module.as_deref().unwrap_or("-");
            let _ = writeln!(text, "{module} {} {}", u8::from(test.root), test.name);
            text
        });
        let target = step
            .target
            .packages
            .iter()
            .map(|name| format!("--package={name}"))
            .chain(step.target.args.iter().cloned())
            .fold(String::new(), |text, word| format!("{text}{word}\n"));
        let code = format!(
            "lock_secs={LOCK_SECS} arm={} tree={} limit={} jobs={} threads={} small={} \
             until_kill={} absent='{ABSENT}' tests={} target={} find={} \
             lines={} meminfo={} config={config}\n{HEAD}{ARM}",
            step.arm.name(),
            commit(step.tree)?,
            step.limit_secs,
            if step.frugal { 1 } else { 2 },
            test_threads(step),
            u8::from(step.small),
            u8::from(step.until_kill),
            STANDARD.encode(tests),
            STANDARD.encode(target),
            STANDARD.encode(FIND),
            STANDARD.encode(lines),
            self.meminfo,
        );
        let seen = self
            .job(
                &project.name,
                &format!("{key}:job"),
                &code,
                step.limit_secs + STEP_GRACE,
                alive,
            )
            .await?;
        let tail = last_lines(&seen.tail);
        let absent = seen.tail.trim_end().ends_with(ABSENT);
        let cut = match seen.exit {
            Some(LATE) => true,
            Some(UNPREPARED) => return Err(StepError::Unprepared),
            Some(NO_MEMORY) => return Err(StepError::Memory(tail)),
            Some(NO_BUILD) => return Err(StepError::Baseline(tail)),
            Some(NO_TEST) => {
                return Err(StepError::Refused(String::from(
                    "none of the tests that the branch adds or edits is in this build. They are \
                     probably behind a feature that it leaves out",
                )));
            }
            Some(LOCKED) => return Err(StepError::Failed(tail)),
            Some(code) if wrote_outcomes(code) => false,
            Some(code) => {
                return Err(StepError::Failed(format!(
                    "cargo mutants ended with {code}: {tail}"
                )));
            }
            None => return Err(StepError::Failed(String::from("the step was lost"))),
        };
        let code = format!(
            "{HEAD}cat -- \"$home/out-{}/mutants.out/outcomes.json\"\n",
            step.arm.name()
        );
        let read = self
            .call(&project.name, &format!("{key}:outcomes"), &code)
            .await;
        if cut {
            // The time can end before the tool writes an outcome.
            let text = match read {
                Ok(text) => text,
                Err(StepError::Failed(_)) => String::new(),
                Err(error) => return Err(error),
            };
            return Ok(ArmReport {
                cut: true,
                absent,
                ..mutant_plan::parse_outcomes(&text).unwrap_or_default()
            });
        }
        let report = mutant_plan::parse_gate_outcomes(&read?)
            .map_err(|error| StepError::Failed(error.to_string()))?;
        if report.baseline_ok {
            Ok(ArmReport { absent, ..report })
        } else {
            Err(StepError::Baseline(tail))
        }
    }
}

impl Shards for SpriteShards {
    fn prepare<'a>(
        &'a self,
        run: &'a MutantRun,
        key: &'a str,
        alive: &'a (dyn Fn() -> bool + Sync),
    ) -> BoxFuture<'a, Result<Prepared, StepError>> {
        Box::pin(self.prepared(run, key, alive))
    }

    fn arm<'a>(
        &'a self,
        run: &'a MutantRun,
        key: &'a str,
        step: ArmStep<'a>,
        alive: &'a (dyn Fn() -> bool + Sync),
    ) -> BoxFuture<'a, Result<ArmReport, StepError>> {
        Box::pin(async move { self.ran(run, key, &step, alive).await })
    }
}

/// The steps of a real run.
#[must_use]
pub fn steps(projects: Arc<Projects>) -> Steps {
    Arc::new(SpriteShards {
        projects,
        pace: PACE,
        meminfo: MEMINFO,
    })
}

/// `seen`, a job that ended, or why it says nothing of the branch.
///
/// A job is lost when its Sprite restarted. A build that took all the memory
/// is the known cause, so it counts as one.
fn ended(seen: JobSeen) -> Result<JobSeen, StepError> {
    match seen.why.as_deref() {
        Some("exited") => Ok(seen),
        why => {
            let mut text = format!(
                "the project Sprite ended a step: {}",
                why.unwrap_or("unknown")
            );
            let tail = last_lines(&seen.tail);
            if !tail.is_empty() {
                let _ = write!(text, ": {tail}");
            }
            Err(match why {
                Some("lost") => StepError::Memory(text),
                Some("unwatched") => StepError::Unwatched(text),
                _ => StepError::Failed(text),
            })
        }
    }
}

/// `text`, when it is a commit id. A script takes no other text.
fn commit(text: &str) -> Result<&str, StepError> {
    if (40..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(text)
    } else {
        Err(StepError::Refused(String::from(
            "the run names no commit of git",
        )))
    }
}

/// The lines that `run` changed since its fork point. An error gives none:
/// the sample is then as random as before, and the run still goes on.
async fn changed_lines(git: &Git, run: &MutantRun) -> ChangedLines {
    let args = [
        "-c",
        "core.quotePath=false",
        "diff",
        "-U0",
        "--no-color",
        "--no-ext-diff",
        "--no-renames",
        &run.fork,
        &run.head,
        "--",
        "*.rs",
    ];
    match git.bytes(&args).await {
        Ok(diff) => ChangedLines::of_diff(&String::from_utf8_lossy(&diff)),
        Err(error) => {
            tracing::warn!(run = run.id, %error, "the changed lines of a mutant run do not read");
            ChangedLines::default()
        }
    }
}

/// The text of `path` in `commit`, or an empty one when it is not there.
async fn text_at(git: &Git, commit: &str, path: &str) -> String {
    git.bytes(&["cat-file", "blob", &format!("{commit}:{path}")])
        .await
        .map(|raw| String::from_utf8_lossy(&raw).into_owned())
        .unwrap_or_default()
}

/// The tests that `run` adds or edits, and what the new and the old arm need to
/// build. A bench is no test.
async fn tests_of(git: &Git, run: &MutantRun) -> Result<(Written, Target, Target), String> {
    if !git.is_made() {
        return Err(format!("{} is not checked out", run.project));
    }
    let tree = super::gate::tree_files(git, &run.head).await?;
    let mut texts = Vec::new();
    for path in &run.tests {
        let bench = path.split('/').any(|part| part == "benches");
        if !bench && Path::new(path).extension().is_some_and(|ext| ext == "rs") {
            let fork = text_at(git, &run.fork, path).await;
            texts.push((path.as_str(), fork, text_at(git, &run.head, path).await));
        }
    }
    let files: Vec<TestFile<'_>> = texts
        .iter()
        .map(|(path, fork, head)| TestFile { path, fork, head })
        .collect();
    // A file with no such test builds nothing.
    let mut with = Vec::new();
    let mut edited = Vec::new();
    for file in &files {
        let written = Written::of(&[*file]);
        if !written.is_empty() {
            with.push(file.path);
        }
        if !written.edited.is_empty() {
            edited.push(file.path);
        }
    }
    let roots: BTreeSet<String> = with.iter().filter_map(|p| crate_of(p, &tree)).collect();
    let mut manifests = BTreeMap::new();
    for root in roots {
        let text = text_at(git, &run.head, &format!("{root}Cargo.toml")).await;
        manifests.insert(root, text);
    }
    Ok((
        Written::of(&files),
        Target::of(&with, &tree, &manifests),
        Target::of(&edited, &tree, &manifests),
    ))
}

/// The commit of the old arm of `run`, and a bundle of both arms less the
/// commit that the project Sprite holds already.
async fn bundle_of(git: &Git, run: &MutantRun) -> Result<(String, TempIndex), String> {
    if !git.is_made() {
        return Err(format!("{} is not checked out", run.project));
    }
    let old = super::gate::old_commit(git, run).await?;
    git.ok(&["update-ref", NEW_REF, &run.head], false).await?;
    git.ok(&["update-ref", OLD_REF, &old], false).await?;
    // The guard removes the file, as it removes an index.
    let file = TempIndex::new(&git.meta_dir, "lg-mutants.bundle");
    let path = file.path().to_string_lossy().into_owned();
    let synced = git.mark(SYNCED);
    let less = format!("^{synced}");
    let mut args = vec!["bundle", "create", "-q", &path, NEW_REF, OLD_REF];
    if git
        .ok(&["rev-parse", "--verify", "-q", &synced], false)
        .await
        .is_ok()
    {
        args.push(&less);
    }
    git.ok(&args, false).await?;
    let size = std::fs::metadata(file.path())
        .map_err(|e| format!("git wrote no bundle: {e}"))?
        .len();
    if size > MAX_BUNDLE {
        return Err(format!(
            "the branch adds {size} bytes, past the bound of the mutant gate"
        ));
    }
    Ok((old, file))
}

#[cfg(test)]
#[cfg(target_os = "linux")]
#[path = "sprite_mutants_tests.rs"]
mod tests;
