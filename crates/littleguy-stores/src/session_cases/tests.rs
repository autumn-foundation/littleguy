use littleguy_core::prompt_gate::Side;

use super::*;
use crate::skill_drafts::DraftEvals;

const NOW: i64 = 1_000;

fn stores() -> SqliteStores {
    SqliteStores::open_in_memory().unwrap()
}

fn id_of(id: &str) -> MessageId {
    MessageId::new(id).unwrap()
}

fn case(message: &str, check: &str) -> NewSessionCase {
    NewSessionCase {
        message: id_of(message),
        next: id_of(&format!("{message}-next")),
        kind: Kind::Correction,
        task: String::from("Write the note."),
        checks: vec![Check::Contains(check.to_owned())],
        quote: Some(String::from("start with what changed")),
    }
}

/// A message id whose hash gives `side`.
fn id_on(side: Side, from: usize) -> String {
    (from..from + 1_000)
        .map(|n| format!("lg-{n}"))
        .find(|id| Side::of(id) == side)
        .unwrap()
}

fn draft(stores: &SqliteStores, name: &str) -> i64 {
    let evals = DraftEvals {
        null_hypothesis: "",
        evals: "[]",
    };
    stores
        .add_skill_draft(name, name, "Writes a note.", "Step one.", evals, NOW)
        .unwrap()
}

fn messages(stores: &SqliteStores, of: CaseOf<'_>) -> Vec<String> {
    stores
        .session_cases(of)
        .unwrap()
        .into_iter()
        .map(|found| found.case.message.to_string())
        .collect()
}

const NOTE: CaseOf<'static> = CaseOf::Skill("note");

#[test]
fn a_case_reads_back_as_it_joined() {
    let stores = stores();
    let new = case("lg-1", "what changed");
    let side = stores.join_session_case(NOTE, &new, NOW).unwrap();
    assert_eq!(side, Some(Side::of("lg-1")));
    let found = stores.session_cases(NOTE).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((&found[0].case, Some(found[0].side)), (&new, side));
    assert_eq!(found[0].created_ms, NOW);
    assert_eq!(
        stores.session_cases(CaseOf::Skill("other")).unwrap(),
        Vec::new()
    );
}

#[test]
fn one_message_gives_a_skill_one_case_and_a_dropped_one_stays_away() {
    let stores = stores();
    let new = case("lg-1", "what changed");
    assert!(stores.join_session_case(NOTE, &new, NOW).unwrap().is_some());
    assert_eq!(stores.join_session_case(NOTE, &new, NOW).unwrap(), None);
    let id = stores.session_cases(NOTE).unwrap()[0].id;
    assert!(stores.drop_session_case(id).unwrap());
    assert!(!stores.drop_session_case(id).unwrap());
    assert_eq!(stores.session_cases(NOTE).unwrap(), Vec::new());
    assert_eq!(stores.join_session_case(NOTE, &new, NOW).unwrap(), None);
    assert_eq!(stores.session_case_messages(NOTE).unwrap(), [id_of("lg-1")]);
    // The words of the owner are gone.
    let words: (String, String, Option<String>) = stores
        .read(|conn| {
            Ok(
                conn.query_row("SELECT task, checks, quote FROM session_cases", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?,
            )
        })
        .unwrap();
    assert_eq!(words, (String::new(), String::from("[]"), None));
}

#[test]
fn a_case_joins_the_side_of_the_case_that_shares_its_check() {
    let stores = stores();
    let (train, held_out) = (id_on(Side::Train, 0), id_on(Side::HeldOut, 0));
    for (id, check) in [(&train, "alpha"), (&held_out, "beta")] {
        stores
            .join_session_case(NOTE, &case(id, check), NOW)
            .unwrap();
    }
    let other = id_on(Side::Train, 100);
    let joined = stores.join_session_case(NOTE, &case(&other, "Beta"), NOW);
    assert_eq!(joined.unwrap(), Some(Side::HeldOut));
    let mut both = case("lg-both", "alpha");
    both.checks.push(Check::Absent(String::from("beta")));
    assert_eq!(stores.join_session_case(NOTE, &both, NOW).unwrap(), None);
}

#[test]
fn a_skill_keeps_its_newest_cases() {
    let stores = stores();
    for n in 0..=MAX_KEPT {
        let new = case(&format!("lg-{n}"), &format!("text {n}."));
        stores.join_session_case(NOTE, &new, NOW).unwrap();
    }
    let kept = messages(&stores, NOTE);
    assert_eq!(kept.len(), MAX_KEPT);
    assert_eq!(kept[0], format!("lg-{MAX_KEPT}"));
    assert!(!kept.contains(&String::from("lg-0")));
}

#[test]
fn an_accept_moves_the_cases_of_the_draft_to_its_skill() {
    let stores = stores();
    let id = draft(&stores, "note");
    let of = CaseOf::Draft(id);
    stores
        .join_session_case(NOTE, &case("lg-1", "kept"), NOW)
        .unwrap();
    for (message, check) in [("lg-1", "again"), ("lg-2", "new")] {
        stores
            .join_session_case(of, &case(message, check), NOW)
            .unwrap();
    }
    stores.note_session_look(of, 7).unwrap();
    assert!(stores.accept_skill_draft(id, NOW).unwrap());
    assert_eq!(stores.session_look(of).unwrap(), None);
    assert_eq!(stores.session_look(NOTE).unwrap(), Some(7));
    assert_eq!(messages(&stores, of), Vec::<String>::new());
    assert_eq!(messages(&stores, NOTE), ["lg-2", "lg-1"]);
    let kept = stores.session_cases(NOTE).unwrap();
    assert_eq!(kept[1].case.checks, case("lg-1", "kept").checks);
}

#[test]
fn a_declined_draft_leaves_no_case() {
    let stores = stores();
    let id = draft(&stores, "note");
    stores
        .join_session_case(CaseOf::Draft(id), &case("lg-1", "text"), NOW)
        .unwrap();
    assert!(stores.close_skill_draft(id, false).unwrap());
    assert_eq!(
        stores.session_case_messages(CaseOf::Draft(id)).unwrap(),
        Vec::<MessageId>::new()
    );
}

#[test]
fn a_merge_takes_the_cases_and_no_check_ends_on_both_sides() {
    let stores = stores();
    let (train, held_out) = (id_on(Side::Train, 0), id_on(Side::HeldOut, 0));
    stores
        .join_session_case(NOTE, &case(&train, "same"), NOW)
        .unwrap();
    let old = CaseOf::Skill("old");
    stores
        .join_session_case(old, &case(&held_out, "same"), NOW)
        .unwrap();
    stores
        .join_session_case(old, &case("lg-9000", "other"), NOW)
        .unwrap();
    stores.note_session_look(old, 5).unwrap();
    stores.note_session_look(NOTE, 9).unwrap();
    stores.merge_session_cases("old", "note").unwrap();
    assert_eq!(stores.session_look(NOTE).unwrap(), Some(5));
    stores.merge_session_cases("note", "note").unwrap();
    assert_eq!(messages(&stores, NOTE), [String::from("lg-9000"), train]);
    assert_eq!(messages(&stores, old), Vec::<String>::new());
}

#[test]
fn a_retire_deletes_the_cases() {
    let stores = stores();
    stores
        .join_session_case(NOTE, &case("lg-1", "text"), NOW)
        .unwrap();
    stores.note_session_look(NOTE, 7).unwrap();
    stores.forget_session_cases("note").unwrap();
    assert_eq!(stores.session_look(NOTE).unwrap(), None);
    assert_eq!(
        stores.session_case_messages(NOTE).unwrap(),
        Vec::<MessageId>::new()
    );
}

#[test]
fn an_edit_keeps_the_side_and_never_shares_a_check_with_the_other_side() {
    let stores = stores();
    let (train, held_out) = (id_on(Side::Train, 0), id_on(Side::HeldOut, 0));
    stores
        .join_session_case(NOTE, &case(&train, "one"), NOW)
        .unwrap();
    stores
        .join_session_case(NOTE, &case(&held_out, "two"), NOW)
        .unwrap();
    let id = stores.session_cases(NOTE).unwrap()[1].id;
    let edit = |id, check: &str| {
        let checks = [Check::Contains(check.to_owned())];
        stores.edit_session_case(id, "Write it.", &checks).unwrap()
    };
    assert_eq!(edit(id, "two"), Edited::OtherSide);
    assert_eq!(edit(id, "three"), Edited::Done);
    assert_eq!(edit(SessionCaseId::new(999), "three"), Edited::Unknown);
    let found = &stores.session_cases(NOTE).unwrap()[1];
    assert_eq!(
        (found.side, found.case.task.as_str()),
        (Side::Train, "Write it.")
    );
    assert_eq!(found.case.checks, [Check::Contains(String::from("three"))]);
    assert_eq!(found.case.quote, case(&train, "one").quote);
    assert!(stores.drop_session_case(id).unwrap());
    assert_eq!(edit(id, "four"), Edited::Unknown);
}

#[test]
fn the_owner_reads_every_live_case_with_its_skill() {
    let stores = stores();
    let id = draft(&stores, "brief");
    for (of, message) in [
        (NOTE, "lg-1"),
        (CaseOf::Draft(id), "lg-2"),
        (NOTE, "lg-3"),
        (NOTE, "lg-4"),
    ] {
        stores
            .join_session_case(of, &case(message, "text"), NOW)
            .unwrap();
    }
    let dropped = stores.session_cases(NOTE).unwrap()[0].id;
    stores.drop_session_case(dropped).unwrap();
    let all = stores.all_session_cases().unwrap();
    let rows: Vec<_> = all
        .iter()
        .map(|found| {
            (
                found.skill.as_str(),
                found.draft,
                found.case.case.message.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("brief", Some(id), "lg-2"),
            ("note", None, "lg-3"),
            ("note", None, "lg-1")
        ]
    );
}
