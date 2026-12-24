//! Fills `memory.db` and a scripts folder with the saved scripts of a
//! long-lived agent, for `cargo xtask profile sql --scripts` (ADR
//! `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features scripts,skills --example
//! scripts_fixture -- <memory.db> <scripts folder> <scripts>`
//!
//! The fixture goes through the public calls of the store, as the draft
//! tool, the vet, the owner and `run_script` do. The shape is fixed, so two
//! runs make the same file:
//!
//! - Three scripts in four come from the assistant. The accepted revisions
//!   of a script follow a skewed cycle: most have one or two, a few have
//!   many. Each revision keeps its vet.
//! - One script in four is an add of the owner. It names no draft. An older
//!   text of it has a vet, and its own text waits in the vet queue.
//! - One script in six declares no usage, as one from before the usages.
//! - The file of one script in sixteen is gone.
//! - For each two scripts, the owner declined one draft. One draft for each
//!   two scripts waits, up to the cap of the store. One waiting draft in
//!   three revises a kept script. One in four has the vet of an older
//!   text. The daemon vets each one at its start, and the queued adds too.
//! - The runs of a year follow a skewed cycle: a few scripts run on most
//!   ticks. The log keeps the newest rows up to its cap. Most runs exit
//!   with 0. The rest exit with a declared code, exit with a code that the
//!   usage does not name, are refused, or have no end.

use std::path::Path;
use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::scripts::{MAX_DRAFTS, NewScriptRun, STARTED, Script, ScriptDraft};
use littleguy_stores::skill_vets::{NewVet, SCRIPT, VetUsage};

type Failure = Box<dyn std::error::Error>;

/// The accepted revisions of each script of the assistant, in a fixed cycle.
const REVISIONS: [u32; 12] = [1, 2, 1, 3, 1, 1, 6, 2, 1, 1, 4, 12];

/// The runs of each script, in a fixed cycle.
const RUNS: [u32; 8] = [300, 4, 40, 12, 0, 90, 2, 25];

/// The outcome of each run of a script, in a fixed cycle.
const OUTCOMES: [&str; 16] = [
    "exited 0",
    "exited 0",
    "exited 0",
    "exited 0",
    "exited 0",
    "exited 2",
    "exited 0",
    "exited 0",
    "exited 0",
    "exited 7",
    "exited 0",
    "exited 0",
    "refused: the argument `path` is missing",
    "exited 0",
    STARTED,
    "exited 0",
];

/// The usage of a script. It names the exit codes 0 and 2.
const USAGE: &str = r#"{"args":[{"name":"path","pattern":"[a-z/]+","required":true}],"exits":[{"code":0,"meaning":"done"},{"code":2,"meaning":"nothing to do"}]}"#;

/// The first moment of the fixture: 2025-12-13, a year before its reads.
const START_MS: i64 = 1_765_584_000_000;

/// One hour, the step of the clock between two writes of the fixture.
const HOUR_MS: i64 = 3_600_000;

/// The store and the folder, with a clock that moves one hour for each
/// write.
struct Fixture<'a> {
    stores: SqliteStores,
    dir: &'a Path,
    now_ms: i64,
    drafts: u32,
}

impl Fixture<'_> {
    const fn tick(&mut self) -> i64 {
        self.now_ms += HOUR_MS;
        self.now_ms
    }

    /// Files a draft of the script `name`. Returns its id.
    fn draft(&mut self, name: &str, usage: &str) -> Result<(i64, String), Failure> {
        let n = self.drafts;
        self.drafts += 1;
        let code = code(name, n);
        let now_ms = self.tick();
        let id = self.stores.add_script_draft(
            &format!("draft-{n}"),
            &ScriptDraft {
                id: 0,
                name: name.to_owned(),
                runtime: String::from("python3"),
                description: description(name),
                code: code.clone(),
                created_ms: now_ms,
                usage: usage.to_owned(),
                purpose: format!("Keep the report of {name} current."),
            },
            now_ms,
        )?;
        Ok((id, code))
    }

    /// Keeps the vet of the draft `draft`, or of an add with no draft.
    fn vet(&mut self, name: &str, draft: Option<i64>, verdict: &str) -> Result<(), Failure> {
        let at_ms = self.tick();
        self.stores.add_vet(&NewVet {
            subject: SCRIPT,
            name,
            draft,
            digest: &format!("digest-{name}-{}", draft.unwrap_or(0)),
            verdict,
            ops: "[]",
            note: None,
            prompt: "vet-1",
            model: "offline",
            usage: Some(VetUsage {
                input_tokens: 1_200,
                output_tokens: 90,
                cost_usd_micros: Some(410),
            }),
            at_ms,
        })?;
        Ok(())
    }

    /// The kept script `name` with `code`, accepted now, and its file.
    fn kept(&mut self, name: &str, code: &str, usage: &str) -> Result<Script, Failure> {
        let file = format!("{name}.py");
        std::fs::write(self.dir.join(&file), code)?;
        Ok(Script {
            name: name.to_owned(),
            runtime: String::from("python3"),
            description: description(name),
            file,
            // No digest crate is in reach here, so each file shows as
            // changed. The listing reads and hashes it all the same.
            sha256: format!("{:064x}", self.drafts),
            accepted_ms: self.tick(),
            usage: usage.to_owned(),
        })
    }

    /// One script of the assistant: each revision is drafted, vetted and
    /// accepted.
    fn assistant_script(&mut self, name: &str, revisions: u32, usage: &str) -> Result<(), Failure> {
        for _ in 0..revisions {
            let (id, code) = self.draft(name, usage)?;
            self.vet(name, Some(id), "note")?;
            let script = self.kept(name, &code, usage)?;
            self.stores.accept_script_draft(id, &script)?;
        }
        Ok(())
    }

    /// One script that the owner adds. The daemon names the declared use of
    /// an add so, and the listing looks for the vet of that use.
    fn owner_script(&mut self, name: &str) -> Result<(), Failure> {
        let code = code(name, 0);
        let script = self.kept(name, &code, "")?;
        self.stores.put_owner_script(&script)?;
        self.vet(name, None, "clear")?;
        let declared_use = format!("Script {name}: {}", script.description);
        let now_ms = self.tick();
        self.stores
            .queue_vet(SCRIPT, name, &declared_use, &code, now_ms)?;
        Ok(())
    }

    /// The runs of `count` scripts, one of each script in turn, so the
    /// newest rows of the log hold every script that still runs.
    fn runs(&mut self, count: u32) -> Result<(), Failure> {
        let most = RUNS.into_iter().max().unwrap_or(0);
        for k in 0..most {
            for n in 0..count {
                let total = RUNS[n as usize % RUNS.len()];
                // The runs of a script end at the last round.
                if k + total < most {
                    continue;
                }
                self.now_ms += 60_000;
                self.stores.record_script_run(&NewScriptRun {
                    key: &format!("run-{n}-{k}"),
                    name: &format!("script-{n}"),
                    args: &[String::from("docs/reports")],
                    stdin: None,
                    run_id: &format!("run-{k}"),
                    outcome: OUTCOMES[(k + n) as usize % OUTCOMES.len()],
                    duration_ms: 240,
                    at_ms: self.now_ms,
                })?;
            }
        }
        Ok(())
    }
}

/// The description of the script `name`.
fn description(name: &str) -> String {
    format!("Writes the report of {name}. The argument is a folder.")
}

/// The code of the draft `n`, of the script `name`.
fn code(name: &str, n: u32) -> String {
    let steps: Vec<String> = (1..=30)
        .map(|step| format!("print('step {step} of {name}', sys.argv[1])"))
        .collect();
    format!("# Revision {n}.\nimport sys\n{}\n", steps.join("\n"))
}

/// Fills the store at `db` and the folder `dir` with `count` kept scripts.
fn fill(db: &str, dir: &Path, count: u32) -> Result<(), Failure> {
    std::fs::create_dir_all(dir)?;
    let mut fixture = Fixture {
        stores: SqliteStores::open(db)?,
        dir,
        now_ms: START_MS,
        drafts: 1,
    };
    for n in 0..count {
        let name = format!("script-{n}");
        if n % 4 == 3 {
            fixture.owner_script(&name)?;
        } else {
            let usage = if n % 6 == 5 { "" } else { USAGE };
            fixture.assistant_script(&name, REVISIONS[n as usize % REVISIONS.len()], usage)?;
        }
        if n % 2 == 0 {
            let declined = format!("declined-{n}");
            let (id, _) = fixture.draft(&declined, USAGE)?;
            fixture.vet(&declined, Some(id), "flag")?;
            fixture.stores.decline_script_draft(id)?;
        }
        if n % 16 == 9 {
            std::fs::remove_file(dir.join(format!("{name}.py")))?;
        }
    }
    fixture.runs(count)?;
    for n in 0..(count / 2).min(u32::try_from(MAX_DRAFTS)?) {
        let name = if n % 3 == 1 {
            format!("script-{n}")
        } else {
            format!("waiting-{n}")
        };
        let (id, _) = fixture.draft(&name, USAGE)?;
        if n % 4 == 3 {
            fixture.vet(&name, Some(id), "note")?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(db), Some(dir), Some(count)) = (
        args.next(),
        args.next(),
        args.next().and_then(|count| count.parse().ok()),
    ) else {
        eprintln!("usage: scripts_fixture <memory.db> <scripts folder> <scripts>");
        return ExitCode::FAILURE;
    };
    match fill(&db, Path::new(&dir), count) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("scripts_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
