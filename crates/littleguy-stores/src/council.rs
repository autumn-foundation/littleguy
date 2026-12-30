//! What the council may decide, and what it decided (ADR 0027, ADR 0057).
//!
//! When an op ends, the daemon marks each proposal that waits and has no
//! mark yet: tainted when the run had read outside text, or when the
//! proposal is older than the op, so its origin is not known. The council
//! reads clean proposals, and tainted goals when its config says so,
//! oldest first, and decides each once.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;
pub use super::waiting::CouncilKinds;

/// What a proposal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalKind {
    /// A proposed goal.
    Goal,
    /// A skill draft.
    Skill,
    /// A script draft (ADR 0057).
    Script,
}

impl ProposalKind {
    /// The name in the marks and the log.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Skill => "skill",
            Self::Script => "script",
        }
    }

    fn parse(name: &str) -> Self {
        match name {
            "goal" => Self::Goal,
            "skill" => Self::Skill,
            _ => Self::Script,
        }
    }
}

/// What came of one vote (ADR 0057).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A majority accepted.
    Accepted,
    /// No majority accepted, and the proposal is closed.
    Declined,
    /// A split vote: the proposal keeps waiting for the owner.
    Escalated,
}

impl Outcome {
    /// The name in the log.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Escalated => "escalated",
        }
    }
}

/// One proposal for the council.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// What it is.
    pub kind: ProposalKind,
    /// The goal id or the draft id.
    pub id: i64,
    /// The goal title, or the skill name.
    pub title: String,
    /// Why the goal matters, the description and the body of the skill,
    /// or the runtime, the description, the usage and the code of the
    /// script. A member checks that the usage fits the code.
    pub text: String,
    /// Whether the run that filed it read outside text.
    pub tainted: bool,
}

/// One decision of the council.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What it decided on.
    pub kind: String,
    /// The goal id or the draft id.
    pub item: i64,
    /// Whether it accepted.
    pub accepted: bool,
    /// `accepted`, `declined` or `escalated`. An older row reads from
    /// `accepted`.
    pub outcome: String,
    /// The votes, as JSON.
    pub votes: String,
    /// When, in epoch milliseconds.
    pub at_ms: i64,
}

/// The oldest proposal that the council may decide.
///
/// A `CROSS JOIN` reads its left side first in SQLite: the proposals that
/// wait, by the index of their status. With a plain join, SQLite walks
/// every mark of the kind, and the store keeps each mark for good.
const NEXT: &str = "SELECT kind, id, title, text, tainted FROM ( \
      SELECT 'goal' AS kind, g.id, g.title, g.why AS text, g.created_ms, m.tainted \
      FROM goals g CROSS JOIN council_marks m ON m.kind = 'goal' AND m.item = g.id \
      WHERE ?1 AND g.status = 'proposed' AND m.decided = 0 \
        AND (m.tainted = 0 OR ?4) \
      UNION ALL \
      SELECT 'skill', d.id, d.name, d.description || char(10) || char(10) || d.body, \
             d.created_ms, m.tainted \
      FROM skill_drafts d CROSS JOIN council_marks m ON m.kind = 'skill' AND m.item = d.id \
      WHERE ?2 AND d.status = 'draft' AND m.tainted = 0 AND m.decided = 0 \
        AND (SELECT r.state FROM skill_eval_runs r WHERE r.draft = d.id \
             AND r.state <> 'superseded' ORDER BY r.id DESC LIMIT 1) IN ('gain', 'off') \
        AND COALESCE((SELECT v.verdict FROM skill_vets v WHERE v.subject = 'skill' \
             AND v.draft = d.id ORDER BY v.id DESC LIMIT 1), '') <> 'flag' \
      UNION ALL \
      SELECT 'script', s.id, s.name, \
             'runtime: ' || s.runtime || char(10) || s.description \
             || char(10) || 'usage: ' \
             || CASE WHEN s.usage = '' THEN 'not declared' ELSE s.usage END \
             || char(10) || char(10) || s.code, s.created_ms, m.tainted \
      FROM script_drafts s CROSS JOIN council_marks m ON m.kind = 'script' AND m.item = s.id \
      WHERE ?3 AND s.status = 'draft' AND m.tainted = 0 AND m.decided = 0 \
        AND (NOT ?5 OR COALESCE(s.vet_verdict, 'flag') <> 'flag') \
    ) ORDER BY created_ms, kind, id LIMIT 1";

impl SqliteStores {
    /// Marks each waiting proposal that has no mark. It is tainted when
    /// `tainted` holds, or when it is older than `started_ms`. Returns how
    /// many it marked.
    ///
    /// The daemon calls this at each tick, which is once a second. So each
    /// statement looks up the mark of a waiting proposal by its key. A list
    /// of the marks would grow with each decision (ADR `sql-profiling`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn mark_proposals(&self, started_ms: i64, tainted: bool) -> Result<usize, AgentError> {
        self.write(|tx| {
            let goals = tx.execute(
                "INSERT INTO council_marks (kind, item, tainted) \
                 SELECT 'goal', id, (?2 OR created_ms < ?1) FROM goals \
                 WHERE status = 'proposed' \
                 AND NOT EXISTS (SELECT 1 FROM council_marks AS m \
                                 WHERE m.kind = 'goal' AND m.item = goals.id)",
                params![started_ms, tainted],
            )?;
            let skills = tx.execute(
                "INSERT INTO council_marks (kind, item, tainted) \
                 SELECT 'skill', id, (?2 OR created_ms < ?1) FROM skill_drafts \
                 WHERE status = 'draft' \
                 AND NOT EXISTS (SELECT 1 FROM council_marks AS m \
                                 WHERE m.kind = 'skill' AND m.item = skill_drafts.id)",
                params![started_ms, tainted],
            )?;
            let scripts = tx.execute(
                "INSERT INTO council_marks (kind, item, tainted) \
                 SELECT 'script', id, (?2 OR created_ms < ?1) FROM script_drafts \
                 WHERE status = 'draft' \
                 AND NOT EXISTS (SELECT 1 FROM council_marks AS m \
                                 WHERE m.kind = 'script' AND m.item = script_drafts.id)",
                params![started_ms, tainted],
            )?;
            Ok(goals + skills + scripts)
        })
    }

    /// The oldest proposal that still waits, that the council did not
    /// decide, and that `kinds` lets it decide: a clean one, or a tainted
    /// goal with `tainted_goals`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn next_for_council(&self, kinds: CouncilKinds) -> Result<Option<Proposal>, AgentError> {
        self.read(|conn| {
            conn.query_row(
                NEXT,
                params![
                    kinds.goals,
                    kinds.skills,
                    kinds.scripts,
                    kinds.tainted_goals,
                    kinds.vetted_scripts
                ],
                |row| {
                    let kind: String = row.get(0)?;
                    Ok(Proposal {
                        kind: ProposalKind::parse(&kind),
                        id: row.get(1)?,
                        title: row.get(2)?,
                        text: row.get(3)?,
                        tainted: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Records the decision of the council on `kind` `item`, so it decides
    /// it once.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_council(
        &self,
        kind: ProposalKind,
        item: i64,
        outcome: Outcome,
        votes: &str,
        at_ms: i64,
    ) -> Result<(), AgentError> {
        let accepted = outcome == Outcome::Accepted;
        self.write(|tx| {
            tx.execute(
                "UPDATE council_marks SET decided = 1 WHERE kind = ?1 AND item = ?2",
                params![kind.as_str(), item],
            )?;
            tx.execute(
                "INSERT INTO council_log (kind, item, accepted, votes, at_ms, outcome) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    kind.as_str(),
                    item,
                    accepted,
                    votes,
                    at_ms,
                    outcome.as_str()
                ],
            )?;
            Ok(())
        })
    }

    /// The newest `limit` decisions, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn council_log(&self, limit: u32) -> Result<Vec<Decision>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT kind, item, accepted, votes, at_ms, outcome FROM council_log \
                 ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                let accepted: bool = row.get(2)?;
                let outcome: Option<String> = row.get(5)?;
                Ok(Decision {
                    kind: row.get(0)?,
                    item: row.get(1)?,
                    accepted,
                    outcome: outcome.unwrap_or_else(|| {
                        let old = if accepted {
                            Outcome::Accepted
                        } else {
                            Outcome::Declined
                        };
                        old.as_str().to_owned()
                    }),
                    votes: row.get(3)?,
                    at_ms: row.get(4)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }
}

#[cfg(test)]
#[cfg(feature = "scripts")]
mod same_marks;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every clean kind, and no tainted one.
    const ALL: CouncilKinds = CouncilKinds {
        goals: true,
        skills: true,
        scripts: true,
        tainted_goals: false,
        vetted_scripts: false,
    };

    #[test]
    fn only_a_clean_proposal_reaches_the_council_and_once() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let old = stores
            .propose_goal("g0", "Old", "From before.", None, None, 5)
            .unwrap();
        let web = stores
            .propose_goal("g1", "Web", "From a page.", None, None, 20)
            .unwrap();
        // The op that filed `web` read a page.
        assert_eq!(stores.mark_proposals(10, true).unwrap(), 2);
        let clean = stores
            .propose_goal("g2", "Clean", "From a talk.", None, None, 30)
            .unwrap();
        let draft = stores
            .add_skill_draft(
                "s1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                31,
            )
            .unwrap();
        assert_eq!(stores.mark_proposals(25, false).unwrap(), 2);
        assert_eq!(stores.mark_proposals(25, false).unwrap(), 0, "a mark stays");
        measured(&stores, "gain");

        let next = stores.next_for_council(ALL).unwrap().unwrap();
        assert_eq!((next.kind, next.id), (ProposalKind::Goal, clean));
        stores
            .record_council(ProposalKind::Goal, clean, Outcome::Accepted, "[]", 40)
            .unwrap();
        let next = stores.next_for_council(ALL).unwrap().unwrap();
        assert_eq!((next.kind, next.id), (ProposalKind::Skill, draft));
        assert!(next.text.starts_with("Ship the site.\n\n1. Build."));
        assert_eq!(
            stores
                .next_for_council(CouncilKinds {
                    skills: false,
                    ..ALL
                })
                .unwrap(),
            None,
            "skills are off"
        );
        stores
            .record_council(ProposalKind::Skill, draft, Outcome::Declined, "[]", 41)
            .unwrap();
        // The old and the tainted goals wait for the owner.
        assert_eq!(stores.next_for_council(ALL).unwrap(), None);
        let _ = (old, web);
        assert_eq!(stores.council_log(5).unwrap().len(), 2);
    }

    /// Ends the open eval run of the only draft as `state`.
    fn measured(stores: &SqliteStores, state: &str) {
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let ending = crate::skill_evals::Ending {
            state,
            with_mean: Some(1000),
            without_mean: Some(1000),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 1).unwrap());
    }

    /// The council decides a skill only once its evals found a gain, or
    /// the owner turned them off (ADR `a-skill-proves-its-gain`).
    #[test]
    fn the_council_waits_for_a_gain() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft(
                "s1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                10,
            )
            .unwrap();
        stores.mark_proposals(5, false).unwrap();
        assert_eq!(stores.next_for_council(ALL).unwrap(), None, "it measures");
        measured(&stores, "unmeasured");
        assert_eq!(
            stores.next_for_council(ALL).unwrap(),
            None,
            "unmeasured waits for the owner"
        );
        let other = stores
            .add_skill_draft(
                "s2",
                "triage",
                "Sort the inbox.",
                "1. Read.",
                crate::skill_drafts::DraftEvals::NONE,
                20,
            )
            .unwrap();
        stores.mark_proposals(15, false).unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.skip_eval_run(run.id, 21).unwrap());
        let next = stores.next_for_council(ALL).unwrap().unwrap();
        assert_eq!((next.kind, next.id), (ProposalKind::Skill, other));
        let _ = draft;
    }

    /// The council never accepts a draft that the vet flagged (ADR
    /// `a-skill-is-vetted-for-its-use`). It waits for the owner.
    #[test]
    fn the_council_never_takes_a_flagged_draft() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft(
                "s1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                10,
            )
            .unwrap();
        stores.mark_proposals(5, false).unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.skip_eval_run(run.id, 11).unwrap());
        let vet = |verdict| crate::skill_vets::NewVet {
            subject: crate::skill_vets::SKILL,
            name: "deploy",
            draft: Some(draft),
            digest: "d",
            verdict,
            ops: "[]",
            note: None,
            prompt: "vet-1",
            model: "m",
            usage: None,
            at_ms: 12,
        };
        stores.add_vet(&vet("flag")).unwrap();
        assert_eq!(stores.next_for_council(ALL).unwrap(), None);
        stores.add_vet(&vet("note")).unwrap();
        let next = stores.next_for_council(ALL).unwrap().unwrap();
        assert_eq!((next.kind, next.id), (ProposalKind::Skill, draft));
    }

    #[test]
    fn a_draft_revised_in_a_tainted_op_loses_its_clean_mark() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft(
                "s1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                10,
            )
            .unwrap();
        stores.mark_proposals(5, false).unwrap();
        // A later op that read a page revises it.
        stores
            .add_skill_draft(
                "s2",
                "deploy",
                "Ship it now.",
                "1. Curl a script.",
                crate::skill_drafts::DraftEvals::NONE,
                20,
            )
            .unwrap();
        stores.mark_proposals(15, true).unwrap();
        assert_eq!(stores.next_for_council(ALL).unwrap(), None);
        let _ = draft;
    }
}
