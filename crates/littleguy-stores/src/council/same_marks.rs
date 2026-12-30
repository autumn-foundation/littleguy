//! The look-up of a mark by its key answers what the walks of every mark
//! answered (ADR `sql-profiling`).

use rusqlite::{OptionalExtension, params};

use super::{CouncilKinds, NEXT, Outcome, ProposalKind};
use crate::SqliteStores;

/// The marks before the look-up by key: each statement lists every mark
/// of its kind.
fn mark_by_lists(stores: &SqliteStores, started_ms: i64, tainted: bool) -> usize {
    stores
        .write(|tx| {
            let mut marked = 0;
            for (kind, table, waits) in [
                ("goal", "goals", "proposed"),
                ("skill", "skill_drafts", "draft"),
                ("script", "script_drafts", "draft"),
            ] {
                marked += tx.execute(
                    &format!(
                        "INSERT INTO council_marks (kind, item, tainted) \
                         SELECT '{kind}', id, (?2 OR created_ms < ?1) FROM {table} \
                         WHERE status = '{waits}' \
                         AND id NOT IN (SELECT item FROM council_marks \
                                        WHERE kind = '{kind}')"
                    ),
                    params![started_ms, tainted],
                )?;
            }
            Ok(marked)
        })
        .unwrap()
}

/// A proposal: its kind, its id, its title, its text and its taint.
type Row = (String, i64, String, String, bool);

/// The oldest proposal of `kinds` with the plain joins, which let SQLite
/// walk the marks.
fn next_by_walks(stores: &SqliteStores, kinds: CouncilKinds) -> Option<Row> {
    let sql = NEXT.replace(" CROSS JOIN ", " JOIN ");
    assert_ne!(sql, NEXT);
    stores
        .read(|conn| {
            Ok(conn
                .query_row(
                    &sql,
                    params![
                        kinds.goals,
                        kinds.skills,
                        kinds.scripts,
                        kinds.tainted_goals,
                        kinds.vetted_scripts
                    ],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .optional()?)
        })
        .unwrap()
}

/// The oldest proposal of `kinds`, as the daemon reads it.
fn next(stores: &SqliteStores, kinds: CouncilKinds) -> Option<Row> {
    let found = stores.next_for_council(kinds).unwrap()?;
    Some((
        found.kind.as_str().to_owned(),
        found.id,
        found.title,
        found.text,
        found.tainted,
    ))
}

/// Every mix of what the council may decide.
fn mixes() -> impl Iterator<Item = CouncilKinds> {
    (0_u8..32).map(|bits| {
        let on = |bit: u8| bits & (1 << bit) != 0;
        CouncilKinds {
            goals: on(0),
            skills: on(1),
            scripts: on(2),
            tainted_goals: on(3),
            vetted_scripts: on(4),
        }
    })
}

/// Every mark: its kind, its item, and whether it is tainted and
/// decided.
fn marks(stores: &SqliteStores) -> Vec<(String, i64, bool, bool)> {
    stores
        .read(|conn| {
            let mut statement = conn.prepare(
                "SELECT kind, item, tainted, decided FROM council_marks ORDER BY kind, item",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
}

/// Does the step `pick` on the item `id` at `at`: it files a goal, a
/// skill or a script, revises a skill draft, closes a proposal, skips an
/// eval run, vets a skill draft, or records a decision. A step that does not fit changes nothing.
fn step(stores: &SqliteStores, pick: u8, id: i64, at: i64) {
    let draft = |name: &str| {
        let evals = crate::skill_drafts::DraftEvals::NONE;
        stores.add_skill_draft(&format!("s{at}"), name, "Ship it.", "1. Build.", evals, at)
    };
    match pick {
        0 => {
            let _ = stores.propose_goal(&format!("g{at}"), "Goal", "Why.", None, None, at);
        }
        1 => {
            let _ = draft(&format!("skill-{at}"));
        }
        // The same name revises the draft that waits, which drops its
        // mark.
        2 => {
            let _ = draft("deploy");
        }
        3 => {
            let script = crate::scripts::ScriptDraft {
                id: 0,
                name: format!("script-{}", at % 4),
                runtime: String::from("python3"),
                description: String::from("Counts lines."),
                code: format!("print({at})"),
                created_ms: at,
                usage: String::new(),
                purpose: String::from("Keep the report current."),
            };
            let _ = stores.add_script_draft(&format!("c{at}"), &script, at);
        }
        4 => {
            stores.decline_goal(id).unwrap();
        }
        5 => {
            stores.close_skill_draft(id, at % 2 == 0).unwrap();
        }
        6 => {
            stores.decline_script_draft(id).unwrap();
        }
        7 | 8 => {
            if let Some(run) = stores.next_eval_run().unwrap() {
                stores.skip_eval_run(run.id, at).unwrap();
            }
        }
        9 => {
            stores
                .add_vet(&crate::skill_vets::NewVet {
                    subject: crate::skill_vets::SKILL,
                    name: "deploy",
                    draft: Some(id),
                    digest: "d",
                    verdict: if at % 2 == 0 { "flag" } else { "clear" },
                    ops: "[]",
                    note: None,
                    prompt: "vet-1",
                    model: "m",
                    usage: None,
                    at_ms: at,
                })
                .unwrap();
        }
        _ => {
            let kind = ProposalKind::parse(["goal", "skill", "script"][usize::from(pick % 3)]);
            stores
                .record_council(kind, id, Outcome::Escalated, "[]", at)
                .unwrap();
        }
    }
}

proptest::proptest! {
    #[test]
    fn the_look_up_by_key_answers_as_the_walks_did(
        steps in proptest::collection::vec((0_u8..17, 1_i64..8, 0_i64..3), 0..40),
    ) {
        let [new, old] = [(); 2].map(|()| SqliteStores::open_in_memory().unwrap());
        for (at, (pick, id, back)) in (1_i64..).zip(steps) {
            if pick >= 13 {
                // The op started now, or before the last proposals.
                let started = at - back;
                let tainted = pick == 16;
                proptest::prop_assert_eq!(
                    new.mark_proposals(started, tainted).unwrap(),
                    mark_by_lists(&old, started, tainted)
                );
            } else {
                step(&new, pick, id, at);
                step(&old, pick, id, at);
            }
            proptest::prop_assert_eq!(marks(&new), marks(&old));
        }
        for kinds in mixes() {
            proptest::prop_assert_eq!(next(&new, kinds), next_by_walks(&new, kinds));
        }
    }
}
