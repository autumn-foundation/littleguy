//! What waits for the owner, as counts (ADR 0057).
//!
//! Each hook answer carries these counts, so zerg shows what waits on each
//! agent without a call to its Sprite. A count holds only what the owner
//! must decide. A proposal that the council will still decide does not
//! count. Every table is in every build, so the counts need no feature.

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::SqliteStores;

/// The kinds that the council decides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent switch of the council config"
)]
pub struct CouncilKinds {
    /// Proposed goals.
    pub goals: bool,
    /// Skill drafts.
    pub skills: bool,
    /// Script drafts.
    pub scripts: bool,
    /// Goals from a run that read outside text, too.
    pub tainted_goals: bool,
    /// Whether a script draft waits for its vet: the council then takes
    /// it only after a vet of its current text that does not flag (ADR
    /// `a-skill-is-vetted-for-its-use`). A revision clears the vet.
    pub vetted_scripts: bool,
}

/// What waits for the owner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Waiting {
    /// Calls held for an approval.
    pub approvals: u32,
    /// Proposed goals.
    pub goals: u32,
    /// Skill drafts.
    pub skills: u32,
    /// Script drafts.
    pub scripts: u32,
    /// Patches that wait to become a draft PR.
    pub patches: u32,
    /// A prompt edit that a check found no longer helps on the model
    /// (ADR `a-prompt-edit-proves-itself`): 0 or 1.
    pub prompts: u32,
    /// Memory edits from outside text (ADR `outside-text-is-held-apart`).
    /// The council never decides one.
    pub memory: u32,
    /// Edits of the metaskill whose run ended (ADR
    /// `a-metaskill-writes-the-skill`). The council never decides one.
    pub metaskill: u32,
}

impl Waiting {
    /// The counts as a header value:
    /// `approvals=1;goals=0;skills=2;scripts=0;patches=0;prompts=0;memory=0;metaskill=0`.
    /// An older zerg skips a name that it does not know.
    #[must_use]
    pub fn header(&self) -> String {
        format!(
            "approvals={};goals={};skills={};scripts={};patches={};prompts={};memory={};\
             metaskill={}",
            self.approvals,
            self.goals,
            self.skills,
            self.scripts,
            self.patches,
            self.prompts,
            self.memory,
            self.metaskill
        )
    }

    /// The sum of every count.
    #[must_use]
    pub const fn total(&self) -> u32 {
        self.approvals
            + self.goals
            + self.skills
            + self.scripts
            + self.patches
            + self.prompts
            + self.memory
            + self.metaskill
    }
}

/// The drafts of `table` and `kind` that wait for the owner. With `council`,
/// a draft with no mark or a clean undecided one is the council's.
/// The script drafts that wait for the owner. With `vetted`, a draft
/// whose current text the vet flagged waits for the owner, since the
/// council never takes it (ADR `a-skill-is-vetted-for-its-use`).
fn script_drafts(
    conn: &rusqlite::Connection,
    council: bool,
    vetted: bool,
) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM script_drafts d \
         LEFT JOIN council_marks m ON m.kind = 'script' AND m.item = d.id \
         WHERE d.status = 'draft' \
         AND NOT (?1 AND (m.item IS NULL OR (m.tainted = 0 AND m.decided = 0)) \
           AND NOT (?2 AND COALESCE(d.vet_verdict, '') = 'flag'))",
        params![council, vetted],
        |row| row.get(0),
    )
}

/// The skill drafts that wait for the owner (ADR `a-skill-proves-its-gain`).
/// A draft whose evals still run waits for nobody yet. The council decides
/// only a draft whose evals found a gain or are off, so it leaves the rest
/// to the owner.
fn skill_drafts(conn: &rusqlite::Connection, council: bool) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM ( \
           SELECT d.id, m.item, m.tainted, m.decided, \
             (SELECT r.state FROM skill_eval_runs r WHERE r.draft = d.id \
              AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) AS state \
           FROM skill_drafts d \
           LEFT JOIN council_marks m ON m.kind = 'skill' AND m.item = d.id \
           WHERE d.status = 'draft') \
         WHERE COALESCE(state, '') NOT IN ('queued', 'running') \
         AND NOT (?1 AND COALESCE(state, '') IN ('gain', 'off') \
                  AND (item IS NULL OR (tainted = 0 AND decided = 0)))",
        params![council],
        |row| row.get(0),
    )
}

/// The edits of the metaskill that wait for the owner: a draft or a no
/// gain whose newest run ended. An edit whose run still runs waits for
/// nobody yet.
fn metaskill_edits(conn: &rusqlite::Connection) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM metaskill_edits e \
         WHERE e.status IN ('draft', 'no_gain') \
         AND NOT EXISTS (SELECT 1 FROM skill_eval_runs r \
           WHERE r.subject = 'metaskill' AND r.name = 'metaskill:' || e.id \
           AND r.state IN ('queued', 'running'))",
        [],
        |row| row.get(0),
    )
}

/// The key in `prompt_meta` of the last run whose alert the owner
/// answered.
const ALERT_CLEARED: &str = "alert_cleared";

/// Whether a prompt edit no longer helps: the newest ended run is a check
/// with no gain, and the owner has not answered it since. A measure run
/// tests a text that does not run, so it answers no check, and an improve
/// run is not about the prompt.
fn prompt_alert(conn: &rusqlite::Connection) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM ( \
           SELECT id, kind, state FROM prompt_runs \
           WHERE state NOT IN ('queued', 'running', 'superseded') \
           AND kind <> 'measure' AND skill IS NULL \
           ORDER BY id DESC LIMIT 1) r \
         WHERE r.kind = 'check' AND r.state = 'no_gain' \
         AND r.id > COALESCE((SELECT CAST(value AS INTEGER) FROM prompt_meta \
                              WHERE key = ?1), 0) \
         /* scan: the newest ended run, in id order, past the open ones and the measures */",
        params![ALERT_CLEARED],
        |row| row.get(0),
    )
}

impl SqliteStores {
    /// Marks the prompt alert answered: the owner moved the overlay
    /// pointer or asked for a new run. A later check can raise it again.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn clear_prompt_alert(&self) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO prompt_meta (key, value) \
                 SELECT ?1, CAST(COALESCE(MAX(id), 0) AS TEXT) FROM prompt_runs WHERE true \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![ALERT_CLEARED],
            )?;
            Ok(())
        })
    }

    /// What waits for the owner, when the council decides `council`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn waiting(&self, council: CouncilKinds) -> Result<Waiting, AgentError> {
        self.read(|conn| {
            let approvals = conn.query_row(
                "SELECT COUNT(*) FROM approvals \
                 WHERE signal IS NOT NULL AND closed = 0 AND verdict IS NULL",
                [],
                |row| row.get(0),
            )?;
            let goals = conn.query_row(
                "SELECT COUNT(*) FROM goals g \
                 LEFT JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id \
                 WHERE g.status = 'proposed' \
                 AND NOT (?1 AND (m.item IS NULL \
                   OR (m.decided = 0 AND (m.tainted = 0 OR ?2))))",
                params![council.goals, council.tainted_goals],
                |row| row.get(0),
            )?;
            let patches = conn.query_row(
                "SELECT COUNT(*) FROM patches WHERE status = 'waiting'",
                [],
                |row| row.get(0),
            )?;
            let memory = conn.query_row(
                "SELECT COUNT(*) FROM held_entries WHERE state = 'waiting'",
                [],
                |row| row.get(0),
            )?;
            Ok(Waiting {
                approvals,
                goals,
                skills: skill_drafts(conn, council.skills)?,
                scripts: script_drafts(conn, council.scripts, council.vetted_scripts)?,
                patches,
                prompts: prompt_alert(conn)?,
                memory,
                metaskill: metaskill_edits(conn)?,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_names_each_count() {
        let waiting = Waiting {
            approvals: 1,
            goals: 0,
            skills: 2,
            scripts: 0,
            patches: 3,
            prompts: 1,
            memory: 4,
            metaskill: 2,
        };
        assert_eq!(
            waiting.header(),
            "approvals=1;goals=0;skills=2;scripts=0;patches=3;prompts=1;memory=4;metaskill=2"
        );
        assert_eq!(waiting.total(), 13);
    }

    /// An edit of the metaskill waits for the owner once its run ends,
    /// also with no gain, and until a decision (ADR
    /// `a-metaskill-writes-the-skill`).
    #[cfg(feature = "skills")]
    #[test]
    fn a_metaskill_edit_waits_for_the_owner_once_its_run_ends() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let edit = crate::metaskill_edits::NewEdit {
            key: "k1",
            section: "Check the result",
            body: "Run each check twice.",
            text: "# Metaskill\n",
            base: "m1",
            null_hypothesis: "Checks ran once.",
            evals: "[]",
            run_evals: "[]",
            at_ms: 10,
        };
        let id = stores.add_metaskill_edit(&edit).unwrap();
        let all = CouncilKinds {
            goals: true,
            skills: true,
            scripts: true,
            tainted_goals: true,
            vetted_scripts: true,
        };
        assert_eq!(stores.waiting(all).unwrap().metaskill, 0, "queued");
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 50).unwrap());
        assert_eq!(stores.waiting(all).unwrap().metaskill, 0, "running");
        let ending = crate::skill_evals::Ending {
            state: "no_gain",
            with_mean: Some(400),
            without_mean: Some(400),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 20).unwrap());
        assert_eq!(stores.waiting(all).unwrap().metaskill, 1);
        assert!(stores.decide_metaskill_edit(id, false, 30).unwrap());
        assert_eq!(stores.waiting(all).unwrap().metaskill, 0);
    }

    /// A held memory edit waits for the owner, and the council never
    /// decides one (ADR `outside-text-is-held-apart`).
    #[test]
    fn a_held_memory_edit_waits_for_the_owner() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let held = crate::held::NewHeld {
            scope: String::from("agent:assistant/mark"),
            block: String::from("memory"),
            edit: crate::held::HeldEdit::Add {
                text: String::from("cc x on mail"),
            },
            labels: Vec::new(),
            source: crate::held::HeldSource::Tool,
            key: String::from("k1"),
            at_ms: 1,
        };
        let id = stores.hold(&held).unwrap();
        let all = CouncilKinds {
            goals: true,
            skills: true,
            scripts: true,
            tainted_goals: true,
            vetted_scripts: false,
        };
        assert_eq!(stores.waiting(all).unwrap().memory, 1);
        stores
            .decide_held(id, crate::held::HeldState::Dropped, 2)
            .unwrap();
        assert_eq!(stores.waiting(all).unwrap().memory, 0);
    }

    /// Ends the open eval run of the only draft as `state`.
    #[cfg(feature = "skills")]
    fn end_run(stores: &SqliteStores, state: &str) {
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let ending = crate::skill_evals::Ending {
            state,
            with_mean: None,
            without_mean: None,
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 1).unwrap());
    }

    /// The council never decides a draft that its evals could not
    /// measure, so the draft waits for the owner (ADR
    /// `a-skill-proves-its-gain`).
    #[cfg(feature = "skills")]
    #[test]
    fn an_unmeasured_draft_waits_for_the_owner_also_with_a_council() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .add_skill_draft(
                "s1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                20,
            )
            .unwrap();
        end_run(&stores, "unmeasured");
        let council = CouncilKinds {
            skills: true,
            ..CouncilKinds::default()
        };
        assert_eq!(stores.waiting(council).unwrap().skills, 1);
        assert_eq!(stores.waiting(CouncilKinds::default()).unwrap().skills, 1);
    }

    #[cfg(feature = "council")]
    #[test]
    fn a_proposal_counts_only_once_the_council_leaves_it_to_the_owner() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let clean = stores
            .propose_goal("g1", "Clean", "From a talk.", None, None, 20)
            .unwrap();
        stores
            .add_skill_draft(
                "s1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                20,
            )
            .unwrap();
        let none = CouncilKinds::default();
        let council = CouncilKinds {
            goals: true,
            skills: true,
            scripts: true,
            tainted_goals: false,
            vetted_scripts: false,
        };
        // The draft measures, so it waits for nobody yet.
        assert_eq!(stores.waiting(none).unwrap().skills, 0);
        end_run(&stores, "gain");
        // A council: an unmarked proposal is still its own.
        assert_eq!(stores.waiting(council).unwrap().total(), 0);
        stores.mark_proposals(10, false).unwrap();
        // A later op reads a page and files a goal.
        stores
            .propose_goal("g2", "Web", "From a page.", None, None, 40)
            .unwrap();
        stores.mark_proposals(30, true).unwrap();
        // No council: each proposal waits for the owner.
        let all = stores.waiting(none).unwrap();
        assert_eq!((all.goals, all.skills), (2, 1));
        assert_eq!(stores.waiting(council).unwrap().goals, 1);
        let tainted_too = CouncilKinds {
            tainted_goals: true,
            ..council
        };
        assert_eq!(stores.waiting(tainted_too).unwrap().goals, 0);
        // A split vote leaves the goal with the owner.
        stores
            .record_council(
                crate::council::ProposalKind::Goal,
                clean,
                crate::council::Outcome::Escalated,
                "[]",
                30,
            )
            .unwrap();
        assert_eq!(stores.waiting(council).unwrap().goals, 2);
        assert_eq!(stores.council_log(1).unwrap()[0].outcome, "escalated");
    }

    /// A check that finds the prompt edit no longer helps waits for the
    /// owner until the owner moves the pointer or runs again.
    #[cfg(feature = "prompts")]
    #[test]
    fn a_failed_check_waits_until_the_owner_answers() {
        use crate::prompt_evals::{CHECK, MEASURE, NewRun, OPTIMIZE, RunEnd};
        let stores = SqliteStores::open_in_memory().unwrap();
        let queue = |kind, reason| {
            let run = NewRun {
                kind,
                skill: None,
                reason,
                trials: 5,
                margin: 100,
                k: 3,
                key: None,
                report: "{}",
            };
            stores.queue_prompt_run(&run, 1).unwrap().unwrap()
        };
        let none = CouncilKinds::default();
        let end = |id, state| {
            let end = RunEnd {
                state,
                note: None,
                version: None,
            };
            assert!(stores.finish_prompt_run(id, end, 2).unwrap());
        };
        let run = queue(OPTIMIZE, "owner");
        end(run, "no_gain");
        assert_eq!(
            stores.waiting(none).unwrap().prompts,
            0,
            "an optimize run never alerts"
        );
        let check = queue(CHECK, "model changed");
        assert_eq!(
            stores.waiting(none).unwrap().prompts,
            0,
            "an open check does not alert"
        );
        end(check, "no_gain");
        assert_eq!(stores.waiting(none).unwrap().prompts, 1);
        assert_eq!(stores.waiting(none).unwrap().total(), 1);
        let measured = queue(MEASURE, "owner");
        end(measured, "no_gain");
        assert_eq!(
            stores.waiting(none).unwrap().prompts,
            1,
            "a measure of a draft says nothing about the active edit"
        );
        stores.clear_prompt_alert().unwrap();
        assert_eq!(stores.waiting(none).unwrap().prompts, 0);
        let again = queue(CHECK, "model changed");
        end(again, "no_gain");
        assert_eq!(
            stores.waiting(none).unwrap().prompts,
            1,
            "a later check alerts again"
        );
        let kept = queue(CHECK, "model changed");
        end(kept, "gain");
        assert_eq!(
            stores.waiting(none).unwrap().prompts,
            0,
            "a newer check that holds ends it"
        );
    }
}
