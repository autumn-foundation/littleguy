use std::fmt::Debug;

use proptest::prelude::*;

use super::*;
use crate::skill_vets::KeptText;

/// The names, one of them a number and one with a quote, since both cross
/// the statement as JSON.
const NAMES: [&str; 4] = ["alpha", "beta", "12", "it's \"q\""];
const DIGESTS: [&str; 3] = ["d0", "d1", "7"];
const DRAFT_STATES: [&str; 4] = ["draft", "accepted", "declined", "no_gain"];
const RUN_STATES: [&str; 4] = ["queued", "gain", "no_gain", "superseded"];
const SUBJECTS: [&str; 3] = [SKILL, "script", "skill-dry-run"];

/// The drafts that a row can name. The last ones do not exist.
const DRAFTS: i64 = 12;

/// The rows of one store: drafts (name, state), vets (subject, name, draft,
/// digest), runs (draft, state), and trials (run, case, arm).
#[derive(Debug, Clone)]
struct Library {
    drafts: Vec<(usize, usize)>,
    vets: Vec<(usize, usize, Option<i64>, usize)>,
    runs: Vec<(Option<i64>, usize)>,
    trials: Vec<(i64, u32, bool)>,
}

fn library() -> impl Strategy<Value = Library> {
    let draft = || prop::option::of(1..=DRAFTS);
    (
        prop::collection::vec((0..NAMES.len(), 0..DRAFT_STATES.len()), 0..10),
        prop::collection::vec(
            (0..SUBJECTS.len(), 0..NAMES.len(), draft(), 0..DIGESTS.len()),
            0..24,
        ),
        prop::collection::vec((draft(), 0..RUN_STATES.len()), 0..16),
        prop::collection::vec((1..=18_i64, 0..3_u32, any::<bool>()), 0..40),
    )
        .prop_map(|(drafts, vets, runs, trials)| Library {
            drafts,
            vets,
            runs,
            trials,
        })
}

/// A store that holds `library`. The rows go in as SQL, so they reach each
/// state, a `NULL` draft and a draft that is gone.
fn stores(library: &Library) -> SqliteStores {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores
        .write(|tx| {
            for (n, (name, state)) in library.drafts.iter().enumerate() {
                tx.execute(
                    "INSERT INTO skill_drafts (name, description, body, status, created_ms) \
                     VALUES (?1, 'd', ?2, ?3, 1)",
                    params![NAMES[*name], format!("body {n}"), DRAFT_STATES[*state]],
                )?;
            }
            for (subject, name, draft, digest) in &library.vets {
                tx.execute(
                    "INSERT INTO skill_vets (subject, name, draft, digest, verdict, ops, prompt, \
                     model, at_ms) VALUES (?1, ?2, ?3, ?4, 'note', '[]', 'p', 'm', 1)",
                    params![SUBJECTS[*subject], NAMES[*name], draft, DIGESTS[*digest]],
                )?;
            }
            for (draft, state) in &library.runs {
                tx.execute(
                    "INSERT INTO skill_eval_runs (subject, draft, name, reason, evals, state, \
                     created_ms) VALUES ('draft', ?1, 'n', 'r', '[]', ?2, 1)",
                    params![draft, RUN_STATES[*state]],
                )?;
            }
            for (n, (run, case_no, with)) in (0_i64..).zip(&library.trials) {
                tx.execute(
                    "INSERT INTO skill_trials (run, case_no, arm, score, status, rounds, tokens, \
                     ms, started_ms) VALUES (?1, ?2, ?3, ?4, 0, NULL, ?4, 1, 1)",
                    params![run, case_no, if *with { "with" } else { "without" }, n],
                )?;
            }
            Ok(())
        })
        .unwrap();
    stores
}

/// Whether `found` answers for each key what `alone` answers, and nothing
/// for any other key.
fn same<K: Eq + Hash + Debug, V: PartialEq + Debug>(
    keys: &[K],
    mut found: HashMap<K, V>,
    alone: impl Fn(&K) -> Option<V>,
) -> Result<(), TestCaseError> {
    for key in keys {
        prop_assert_eq!(found.remove(key), alone(key), "{:?}", key);
    }
    prop_assert!(found.is_empty(), "{:?}", found);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Each read of all the items answers what the read of each item alone
    /// answers: items with no rows, with a `NULL` draft, with rows of
    /// another subject, and items that are not in the store.
    #[test]
    fn a_read_of_every_item_answers_the_read_of_each(library in library()) {
        let stores = stores(&library);
        let drafts: Vec<i64> = (1..=DRAFTS).rev().collect();
        same(&drafts, stores.draft_eval_runs(&drafts).unwrap(), |draft| {
            stores.draft_eval_run(*draft).unwrap()
        })?;
        same(&drafts, stores.skill_draft_vets(&drafts).unwrap(), |draft| {
            stores.draft_vet(SKILL, *draft).unwrap()
        })?;
        let runs: Vec<i64> = (1..=18).rev().collect();
        same(&runs, stores.trials_of_runs(&runs).unwrap(), |run| {
            Some(stores.eval_run_trials(*run).unwrap()).filter(|trials| !trials.is_empty())
        })?;
        let names: Vec<String> = NAMES.map(String::from).to_vec();
        same(&names, stores.accepted_skill_vets(&NAMES).unwrap(), |name| {
            stores.accepted_skill_vet(name).unwrap()
        })?;
        same(&names, stores.accepted_drafts_of(&NAMES).unwrap(), |name| {
            Some(stores.accepted_skill_drafts(name).unwrap()).filter(|drafts| !drafts.is_empty())
        })?;
        for digest in DIGESTS {
            let kept: Vec<(String, String)> =
                names.iter().map(|name| (name.clone(), digest.to_owned())).collect();
            same(&names, stores.kept_skill_vets(&kept).unwrap(), |name| {
                stores.kept_vet(SKILL, name, &KeptText { digest, draft: None }).unwrap()
            })?;
        }
    }
}

#[test]
fn a_read_of_no_items_answers_nothing() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.draft_eval_runs(&[]).unwrap(), HashMap::new());
    assert_eq!(stores.trials_of_runs(&[]).unwrap(), HashMap::new());
    assert_eq!(stores.kept_skill_vets(&[]).unwrap(), HashMap::new());
    assert_eq!(stores.accepted_drafts_of(&[]).unwrap(), HashMap::new());
}
