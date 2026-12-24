//! Fills `memory.db` and a skills folder with the library of a long-lived
//! agent, for `cargo xtask profile sql --skills` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features skills --example
//! skills_fixture -- <memory.db> <skills folder> <skills>`
//!
//! The fixture goes through the public calls of the store, as the draft
//! tool, the eval runner, the vet and the owner do. The shape is fixed, so
//! two runs make the same file:
//!
//! - Three skills in four come from the assistant. The accepted revisions
//!   of a skill follow a skewed cycle: most have one or two, a few have
//!   many. Each revision keeps its vet, its eval run and the trials.
//! - One skill in four is an add of the owner. It has a vet with no draft,
//!   and no evals.
//! - For each two skills, the owner declined one draft and the gate closed
//!   one. One draft for each two skills waits, up to the cap of the store.
//!   One waiting draft in five has no eval cases, so its run has no trials.
//! - The last revision of one skill in eight, and one waiting draft in
//!   four, merge two skills.
//! - A change of the model ran the evals of each kept skill again, twice.

use std::path::Path;
use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::skill_drafts::{DraftEvals, DraftShape, MAX_DRAFTS};
use littleguy_stores::skill_evals::{Arm, Ending, EvalRun, Trial, TrialUsage};
use littleguy_stores::skill_vets::{NewVet, SKILL, VetUsage};

type Failure = Box<dyn std::error::Error>;

/// The accepted revisions of each skill of the assistant, in a fixed cycle.
const REVISIONS: [u32; 12] = [1, 2, 1, 3, 1, 1, 6, 2, 1, 1, 4, 12];

/// The eval cases of each draft, in a fixed cycle.
const CASES: [u32; 4] = [3, 3, 4, 5];

/// The trials of each arm of each case, the least that the gate takes.
const TRIALS: u32 = 5;

/// The margin of each run, where a full score is 1000.
const MARGIN: u32 = 200;

/// The re-runs of each kept skill.
const RERUNS: u32 = 2;

/// The first moment of the fixture: 2025-12-13, a year before its reads.
const START_MS: i64 = 1_765_584_000_000;

/// One hour, the step of the clock between two writes of the fixture.
const HOUR_MS: i64 = 3_600_000;

/// The store, with a clock that moves one hour for each write.
struct Fixture {
    stores: SqliteStores,
    now_ms: i64,
    drafts: u32,
}

impl Fixture {
    const fn tick(&mut self) -> i64 {
        self.now_ms += HOUR_MS;
        self.now_ms
    }

    /// Files a draft of the skill `name`, with its vet. `merge_of` names
    /// the skills that it absorbs, or is empty. Returns its id.
    fn draft(&mut self, name: &str, cases: u32, merge_of: &str) -> Result<i64, Failure> {
        let n = self.drafts;
        self.drafts += 1;
        let evals = cases_json(name, cases);
        let record = format!(
            r#"{{"trigger":"The owner asks about {name}.","steps":[{{"verb":"find the page of {name}","tools":["web_fetch"]}},{{"verb":"write the note {n}","tools":["note_write"]}}],"check":"The note names {name}.","boundary":"Not for a task without {name}."}}"#
        );
        let now_ms = self.tick();
        let id = self.stores.add_shaped_skill_draft(
            &format!("draft-{n}"),
            name,
            &description(name),
            &body(name, n),
            DraftEvals {
                null_hypothesis: "Before the skill, the agent asked the owner for each step.",
                evals: &evals,
            },
            DraftShape {
                record: &record,
                trace: r#"["web_fetch","note_write"]"#,
                merge_of,
                ..DraftShape::NONE
            },
            now_ms,
        )?;
        self.vet(name, Some(id))?;
        Ok(id)
    }

    /// Keeps the vet of the draft `draft`, or of an add with no draft.
    fn vet(&mut self, name: &str, draft: Option<i64>) -> Result<(), Failure> {
        let digest = format!("digest-{name}-{}", draft.unwrap_or(0));
        let at_ms = self.tick();
        self.stores.add_vet(&NewVet {
            subject: SKILL,
            name,
            draft,
            digest: &digest,
            verdict: "note",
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

    /// Runs each queued run to its end in `state`.
    fn finish_queued(&mut self, state: &str) -> Result<(), Failure> {
        while let Some(run) = self.stores.next_eval_run()? {
            self.finish(&run, state)?;
        }
        Ok(())
    }

    /// Records the trials of `run`, and ends it. A run with no cases ends
    /// `unmeasured`.
    fn finish(&mut self, run: &EvalRun, state: &str) -> Result<(), Failure> {
        self.stores.start_eval_run(run.id, TRIALS, MARGIN)?;
        let cases = u32::try_from(run.evals.matches("\"task\"").count())?;
        for case_no in 0..cases {
            for arm in [Arm::With, Arm::Without] {
                for k in 0..TRIALS {
                    self.trial(run.id, case_no, arm, k)?;
                }
            }
        }
        let measured = cases > 0;
        let now_ms = self.tick();
        self.stores.finish_eval_run(
            run.id,
            Ending {
                state: if measured { state } else { "unmeasured" },
                with_mean: measured.then_some(900),
                without_mean: measured.then_some(400),
                note: (!measured).then_some("the draft has no eval cases"),
            },
            now_ms,
        )?;
        Ok(())
    }

    /// Records one trial of the run `run`. One in seven gives no rounds and
    /// no tokens.
    fn trial(&self, run: i64, case_no: u32, arm: Arm, k: u32) -> Result<(), Failure> {
        let told = (case_no + k) % 7 != 6;
        let started_ms = self.now_ms + i64::from(case_no * TRIALS + k) * 1_000;
        self.stores.record_skill_trial(
            run,
            &Trial {
                case_no,
                arm,
                score: if arm == Arm::With { 900 } else { 400 },
                status: 0,
                rounds: told.then_some(3),
                tokens: told.then_some(2_400),
                ms: 8_000,
                started_ms,
                skill_load: None,
            },
            &[TrialUsage {
                model: String::from("offline"),
                calls: 3,
                input_tokens: 2_000,
                output_tokens: 400,
                cost_usd_micros: 900,
                unpriced: 0,
            }],
        )?;
        Ok(())
    }

    /// One kept skill of the assistant: each revision is drafted, vetted,
    /// measured and accepted. The last one is a merge when `merges`. Returns
    /// the text of the last one.
    fn kept(
        &mut self,
        name: &str,
        revisions: u32,
        cases: u32,
        merges: bool,
    ) -> Result<String, Failure> {
        let mut text = String::new();
        for revision in 1..=revisions {
            text = body(name, self.drafts);
            let merge = if merges && revision == revisions {
                merge_json("old-one", "old-two")
            } else {
                String::new()
            };
            let id = self.draft(name, cases, &merge)?;
            self.finish_queued("gain")?;
            let now_ms = self.tick();
            self.stores.accept_skill_draft(id, now_ms)?;
        }
        Ok(text)
    }
}

/// The description of the skill `name`.
fn description(name: &str) -> String {
    format!("How the owner wants {name} done, step by step")
}

/// The body of the draft `n`, of the skill `name`.
fn body(name: &str, n: u32) -> String {
    let steps: Vec<String> = (1..=12)
        .map(|step| {
            format!(
                "{step}. Read the page of {name}, compare it with the last note, and write what changed."
            )
        })
        .collect();
    format!("# {name}\n\nRevision {n}.\n\n{}", steps.join("\n"))
}

/// A merge of the skills `one` and `two`, as JSON. The second one has no
/// measured run, so it has no floor.
fn merge_json(one: &str, two: &str) -> String {
    format!(
        r#"{{"cluster":"{one}+{two}","sources":[{{"name":"{one}","kept_mean":900}},{{"name":"{two}","kept_mean":null}}],"case_sources":[0,1,null],"sections":[]}}"#
    )
}

/// The eval cases of a draft, as JSON.
fn cases_json(name: &str, count: u32) -> String {
    let cases: Vec<String> = (0..count)
        .map(|k| {
            format!(r#"{{"task":"Do {name} for week {k}.","checks":[{{"contains":"{name}"}}]}}"#)
        })
        .collect();
    format!("[{}]", cases.join(","))
}

/// Writes the `SKILL.md` of a kept skill.
fn install(dir: &Path, name: &str, body: &str, author: &str) -> Result<(), Failure> {
    let folder = dir.join(name);
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: \"{}\"\nauthor: {author}\n---\n\n{body}\n",
            description(name)
        ),
    )?;
    Ok(())
}

/// Fills the store at `db` and the folder `dir` with `count` kept skills.
fn fill(db: &str, dir: &Path, count: u32) -> Result<(), Failure> {
    let mut fixture = Fixture {
        stores: SqliteStores::open(db)?,
        now_ms: START_MS,
        drafts: 0,
    };
    for n in 0..count {
        let name = format!("skill-{n}");
        let cases = CASES[n as usize % CASES.len()];
        if n % 4 == 3 {
            install(dir, &name, &body(&name, 0), "owner")?;
            fixture.vet(&name, None)?;
        } else {
            let revisions = REVISIONS[n as usize % REVISIONS.len()];
            let text = fixture.kept(&name, revisions, cases, n % 8 == 2)?;
            install(dir, &name, &text, "littleguy")?;
        }
        if n % 2 == 0 {
            let declined = fixture.draft(&format!("declined-{n}"), cases, "")?;
            fixture.finish_queued("gain")?;
            fixture.stores.close_skill_draft(declined, false)?;
            fixture.draft(&format!("no-gain-{n}"), cases, "")?;
            fixture.finish_queued("no_gain")?;
        }
    }
    for _ in 0..RERUNS {
        let now_ms = fixture.tick();
        fixture
            .stores
            .queue_skill_reruns(None, "model changed", now_ms)?;
        fixture.finish_queued("gain")?;
    }
    for n in 0..(count / 2).min(u32::try_from(MAX_DRAFTS)?) {
        let cases = if n % 5 == 4 { 0 } else { 3 };
        let merge = if n % 4 == 1 {
            merge_json("skill-0", "skill-1")
        } else {
            String::new()
        };
        fixture.draft(&format!("waiting-{n}"), cases, &merge)?;
        fixture.finish_queued("gain")?;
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
        eprintln!("usage: skills_fixture <memory.db> <skills folder> <skills>");
        return ExitCode::FAILURE;
    };
    match fill(&db, Path::new(&dir), count) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("skills_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
