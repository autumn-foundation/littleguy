use std::collections::BTreeMap;
use std::sync::Mutex;

use littleguy_stores::gate_log::Load;

use super::*;

const NOTE: CaseOf<'static> = CaseOf::Skill("note");

const TASK: &str = "Write the release note.";

/// Past work with a script of model answers. An empty script fails.
#[derive(Default)]
struct Past {
    said: Vec<Said>,
    exchanges: BTreeMap<String, Exchange>,
    secrets: Vec<String>,
    answers: Mutex<Vec<String>>,
    asked: Mutex<Vec<(bool, String)>>,
}

impl Work for Past {
    fn said(&self) -> Result<Vec<Said>> {
        Ok(self.said.clone())
    }

    fn exchange(&self, id: &MessageId) -> Result<Option<Exchange>> {
        Ok(self.exchanges.get(id.as_str()).cloned())
    }

    fn secrets(&self) -> &[String] {
        &self.secrets
    }

    fn ask<'a>(&'a self, system: &'a str, brief: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            self.asked
                .lock()
                .unwrap()
                .push((system == PICK_SYSTEM, brief.to_owned()));
            let mut answers = self.answers.lock().unwrap();
            anyhow::ensure!(!answers.is_empty(), "the model failed");
            Ok(answers.remove(0))
        })
    }
}

fn id_of(id: &str) -> MessageId {
    MessageId::new(id).unwrap()
}

/// Past work where the owner corrected the reply to each of `ids`.
fn past(ids: &[&str], answers: &[&str]) -> Past {
    Past {
        said: ids
            .iter()
            .map(|id| Said {
                id: id_of(id),
                text: format!("{TASK} {id}"),
            })
            .collect(),
        exchanges: ids
            .iter()
            .map(|id| {
                let exchange = Exchange {
                    earlier: vec![String::from("We ship on Friday.")],
                    message: TASK.to_owned(),
                    reply: String::from("Many exciting things."),
                    next_id: id_of(&format!("{id}-next")),
                    next: String::from("Too long, start with what changed."),
                };
                ((*id).to_owned(), exchange)
            })
            .collect(),
        answers: Mutex::new(answers.iter().map(|&answer| answer.to_owned()).collect()),
        ..Past::default()
    }
}

/// A case that holds, as the model writes it.
const HOLDS: &str = r#"Here it is: {"kind": "correction", "task": "Write a release note.",
    "checks": [{"contains": "what changed"}], "quote": "start with what changed"}"#;

/// A case whose check passes the reply that the owner corrected.
const TELLS_NOTHING: &str = r#"{"kind": "correction", "task": "Write a release note.",
    "checks": [{"absent": "boring"}], "quote": "start with what changed"}"#;

fn stores() -> SqliteStores {
    SqliteStores::open_in_memory().unwrap()
}

const fn subject() -> Subject<'static> {
    Subject {
        of: NOTE,
        name: "note",
        description: "Writes a release note.",
        record: None,
    }
}

fn messages(stores: &SqliteStores, of: CaseOf<'_>) -> Vec<String> {
    let cases = stores.session_cases(of).unwrap();
    cases
        .into_iter()
        .map(|found| found.case.message.to_string())
        .collect()
}

#[tokio::test]
async fn a_look_picks_messages_and_keeps_the_cases_that_hold() {
    let stores = stores();
    // The model names an id that is not there, too. The oldest message
    // joins first.
    let work = past(
        &["cli-1", "cli-2", "cli-3", "cli-4"],
        &[
            r#"{"ids": [4, 1, 9, 0, 2, 2]}"#,
            HOLDS,
            TELLS_NOTHING,
            r#"{"drop": "it depends on the day"}"#,
        ],
    );
    let joined = look(&stores, &work, &subject(), &[], 7).await.unwrap();
    assert_eq!(joined, 1);
    assert_eq!(messages(&stores, NOTE), ["cli-1"]);
    let found = &stores.session_cases(NOTE).unwrap()[0].case;
    assert_eq!(found.next.as_str(), "cli-1-next");
    assert_eq!(found.task, "Write a release note.");
    assert_eq!(found.quote.as_deref(), Some("start with what changed"));
    assert_eq!(stores.session_look(NOTE).unwrap(), Some(7));

    let asked = work.asked.lock().unwrap().clone();
    let picks: Vec<bool> = asked.iter().map(|(pick, _)| *pick).collect();
    assert_eq!(picks, [true, false, false, false]);
    assert!(asked[0].1.contains("Writes a release note.") && asked[0].1.contains("cli-3"));
    for part in ["We ship on Friday.", TASK, "Many exciting", "Too long"] {
        assert!(asked[1].1.contains(part), "the draft does not read {part}");
    }
}

#[tokio::test]
async fn a_message_that_gave_a_case_is_not_read_again() {
    let stores = stores();
    let work = past(&["cli-1"], &[r#"{"ids": [1]}"#, HOLDS, r#"{"ids": [1]}"#]);
    let loaded = [id_of("cli-1")];
    assert_eq!(look(&stores, &work, &subject(), &[], 7).await.unwrap(), 1);
    // Neither the pick nor a load brings it back, also after a drop.
    let id = stores.session_cases(NOTE).unwrap()[0].id;
    stores.drop_session_case(id).unwrap();
    let again = look(&stores, &work, &subject(), &loaded, 8).await.unwrap();
    assert_eq!(again, 0);
    assert_eq!(work.asked.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn the_ops_that_loaded_the_skill_come_before_the_pick() {
    let stores = stores();
    let ids: Vec<MessageId> = (0..12).map(|n| id_of(&format!("cli-{n}"))).collect();
    let names: Vec<&str> = ids.iter().map(MessageId::as_str).collect();
    let work = past(&names, &[r#"{"drop": "no"}"#; MAX_DRAFTED]);
    look(&stores, &work, &subject(), &ids, 7).await.unwrap();
    let asked = work.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), MAX_DRAFTED);
    assert!(asked.iter().all(|(pick, _)| !pick), "no pick was needed");
}

#[tokio::test]
async fn a_case_with_a_secret_never_joins() {
    let stores = stores();
    let mut work = past(&["cli-1"], &[r#"{"ids": [1]}"#, HOLDS]);
    work.secrets = vec![String::from("what changed")];
    assert_eq!(look(&stores, &work, &subject(), &[], 7).await.unwrap(), 0);
}

#[tokio::test]
async fn a_look_that_fails_counts_as_not_done() {
    let stores = stores();
    let work = past(&["cli-1"], &[]);
    assert!(look(&stores, &work, &subject(), &[], 7).await.is_err());
    assert_eq!(stores.session_look(NOTE).unwrap(), None);
}

/// One op with the message `id` that loaded the skill `name` at `at_ms`.
fn load(name: &str, id: &str, at_ms: i64) -> Load {
    Load {
        at_ms,
        fingerprint: String::from("off"),
        kind: String::from("skill"),
        name: name.to_owned(),
        p: None,
        routed: false,
        loaded: true,
        message: Some(id_of(id)),
    }
}

#[tokio::test]
async fn the_nightly_look_reads_the_skills_that_enough_ops_loaded() {
    let stores = stores();
    let dir = tempfile::tempdir().unwrap();
    for name in ["note", "rare"] {
        crate::skills::write(dir.path(), name, "Writes a note.", "Step one.", "owner").unwrap();
    }
    let ids = ["cli-1", "cli-2", "cli-3"];
    let mut loads: Vec<Load> = ids.iter().map(|id| load("note", id, 5)).collect();
    loads.push(load("rare", "cli-1", 5));
    stores.record_loads(&loads).unwrap();
    // The newest load is drafted last, and the pick finds nothing more.
    let work = past(&ids, &[r#"{"ids": []}"#, HOLDS, HOLDS, HOLDS]);

    look_at_kept(&stores, &work, dir.path(), 10).await.unwrap();
    assert_eq!(work.asked.lock().unwrap().len(), 0, "no look is due");

    ask_for_look(&stores).unwrap();
    look_at_kept(&stores, &work, dir.path(), 10).await.unwrap();
    assert_eq!(messages(&stores, NOTE).len(), 3);
    assert_eq!(stores.session_look(NOTE).unwrap(), Some(10));
    assert_eq!(stores.session_look(CaseOf::Skill("rare")).unwrap(), None);

    // The same ops do not count for the next night.
    ask_for_look(&stores).unwrap();
    look_at_kept(&stores, &work, dir.path(), 20).await.unwrap();
    assert_eq!(work.asked.lock().unwrap().len(), 4);
}

#[test]
fn a_case_with_a_check_that_does_not_read_is_no_case() {
    let odd = r#"{"kind": "accepted", "task": "Do it.", "checks": [{"matches": "x"}]}"#;
    assert_eq!(drafted(odd), None);
    assert_eq!(drafted("no object"), None);
    assert_eq!(drafted(r#"{"kind": "liked", "task": "Do it."}"#), None);
    let quoted = r#"{"kind": "accepted", "task": " Do it. ", "checks": [{"absent": "x"}],
        "quote": "thanks"}"#;
    let found = drafted(quoted).unwrap();
    assert_eq!((found.case.task.as_str(), found.quote), ("Do it.", None));
}

#[test]
fn a_run_takes_held_out_cases_and_corrections_first() {
    let case = |id, side, kind| SessionCase {
        id: littleguy_core::SessionCaseId::new(id),
        side,
        case: NewSessionCase {
            message: id_of(&format!("cli-{id}")),
            next: id_of("cli-next"),
            kind,
            task: id.to_string(),
            checks: Vec::new(),
            quote: None,
        },
        created_ms: 0,
    };
    let kept = vec![
        case(1, Side::HeldOut, Kind::Accepted),
        case(2, Side::Train, Kind::Correction),
        case(3, Side::HeldOut, Kind::Correction),
        case(4, Side::Train, Kind::Accepted),
        case(5, Side::HeldOut, Kind::Correction),
    ];
    let tasks = |most| -> Vec<String> {
        let chosen = chosen(kept.clone(), most);
        chosen.into_iter().map(|case| case.task).collect()
    };
    assert_eq!(tasks(9), ["5", "3", "1", "2", "4"]);
    assert_eq!(tasks(2), ["5", "3"]);
    assert_eq!(tasks(0), Vec::<String>::new());
}
