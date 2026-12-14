use super::*;
use crate::skill_drafts::DraftEvals;

fn vet<'a>(draft: Option<i64>, digest: &'a str, verdict: &'a str, at_ms: i64) -> NewVet<'a> {
    NewVet {
        subject: SKILL,
        name: "deploy",
        draft,
        digest,
        verdict,
        ops: "[]",
        note: None,
        prompt: "vet-1",
        model: "m1",
        usage: Some(VetUsage {
            input_tokens: 100,
            output_tokens: 20,
            cost_usd_micros: Some(7),
        }),
        at_ms,
    }
}

#[test]
fn the_newest_vet_of_a_draft_is_its_vet() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.draft_vet(SKILL, 3).unwrap(), None);
    stores.add_vet(&vet(Some(3), "a", "flag", 10)).unwrap();
    let newest = stores.add_vet(&vet(Some(3), "b", "clear", 20)).unwrap();
    stores.add_vet(&vet(Some(4), "c", "note", 30)).unwrap();
    let found = stores.draft_vet(SKILL, 3).unwrap().unwrap();
    assert_eq!(
        (found.id, found.digest.as_str(), found.verdict.as_str()),
        (newest, "b", "clear")
    );
    assert_eq!(stores.draft_vet(SCRIPT, 3).unwrap(), None);
}

#[test]
fn the_owner_labels_a_vet() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = stores.add_vet(&vet(Some(3), "a", "flag", 10)).unwrap();
    assert!(stores.label_vet(id, "cleared").unwrap());
    assert_eq!(
        stores
            .draft_vet(SKILL, 3)
            .unwrap()
            .unwrap()
            .owner
            .as_deref(),
        Some("cleared")
    );
    assert!(!stores.label_vet(id + 1, "cleared").unwrap());
}

#[test]
fn each_vet_call_counts_as_spend_of_its_model() {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores.add_vet(&vet(Some(3), "a", "flag", 10)).unwrap();
    stores
        .add_vet(&NewVet {
            usage: Some(VetUsage {
                input_tokens: 1,
                output_tokens: 1,
                cost_usd_micros: None,
            }),
            ..vet(Some(3), "b", "clear", 20)
        })
        .unwrap();
    // A vet with no call, such as a text with nothing sensitive, costs
    // nothing.
    stores
        .add_vet(&NewVet {
            model: "",
            usage: None,
            ..vet(Some(3), "c", "clear", 30)
        })
        .unwrap();
    let spend = stores.vet_spend(0).unwrap();
    assert_eq!(spend.len(), 1);
    let row = &spend[0];
    assert_eq!(
        (
            row.calls,
            row.input_tokens,
            row.output_tokens,
            row.cost_usd_micros,
            row.unpriced
        ),
        (2, 101, 21, 7, 1)
    );
    assert_eq!(stores.vet_spend(15).unwrap()[0].calls, 1);
}

#[test]
fn the_log_keeps_the_vets_of_drafts_that_wait() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let evals = DraftEvals {
        null_hypothesis: "I shipped by hand.",
        evals: r#"[{"task":"t","checks":[{"contains":"x"}]}]"#,
    };
    let waiting = stores
        .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals, 1)
        .unwrap();
    stores.add_vet(&vet(Some(waiting), "w", "flag", 1)).unwrap();
    for at in 0..MAX_VETS + 5 {
        stores.add_vet(&vet(None, "x", "clear", 10 + at)).unwrap();
    }
    assert!(stores.draft_vet(SKILL, waiting).unwrap().is_some());
    let count: i64 = stores
        .read(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM skill_vets", [], |row| row.get(0))?))
        .unwrap();
    assert_eq!(count, MAX_VETS + 1);
}

/// The labels count each draft once, by its newest vet, apart for each
/// prompt version. A vet of an add has no draft and no label.
#[test]
fn the_labels_count_each_draft_once_per_prompt() {
    let stores = SqliteStores::open_in_memory().unwrap();
    // Draft 1 flagged, then revised and flagged again: the owner clears it.
    stores.add_vet(&vet(Some(1), "a", "flag", 1)).unwrap();
    let newest = stores.add_vet(&vet(Some(1), "b", "flag", 2)).unwrap();
    assert!(stores.label_vet(newest, "cleared").unwrap());
    // Draft 2 flagged and still waits. Draft 3 cleared, then declined.
    stores.add_vet(&vet(Some(2), "c", "flag", 3)).unwrap();
    let passed = stores.add_vet(&vet(Some(3), "d", "note", 4)).unwrap();
    assert!(stores.label_vet(passed, "declined").unwrap());
    stores.add_vet(&vet(None, "e", "clear", 5)).unwrap();
    // A new prompt version counts apart.
    stores
        .add_vet(&NewVet {
            prompt: "vet-2",
            ..vet(Some(4), "f", "clear", 6)
        })
        .unwrap();
    let labels = stores.vet_labels().unwrap();
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0].prompt, "vet-2");
    assert_eq!((labels[0].flags, labels[0].passed), (0, 1));
    let first = &labels[1];
    assert_eq!(
        (first.flags, first.cleared, first.passed, first.declined),
        (2, 1, 1, 1)
    );
}

#[test]
fn a_dry_run_keeps_one_row_per_item_and_no_kept_lookup_reads_it() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let kept = stores.add_vet(&vet(None, "a", "clear", 10)).unwrap();
    let dry = |digest, at_ms| NewVet {
        subject: SKILL_DRY_RUN,
        ..vet(None, digest, "flag", at_ms)
    };
    let first = stores.add_dry_run_vet(&dry("a", 20)).unwrap();
    let second = stores.add_dry_run_vet(&dry("a", 30)).unwrap();
    assert!(second > first);
    let rows: i64 = stores
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM skill_vets WHERE subject = ?1",
                [SKILL_DRY_RUN],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(rows, 1);
    let text = KeptText {
        digest: "a",
        draft: None,
    };
    let found = stores.kept_vet(SKILL, "deploy", &text).unwrap();
    assert_eq!(found.map(|vet| vet.id), Some(kept));
}
