use std::fmt::Debug;
use std::hash::Hash;

use proptest::prelude::*;

use super::*;
use crate::scripts::NewScriptRun;
use crate::skill_vets::{KeptText, SKILL};

/// The names, one of them a number and one with a quote, since a name
/// crosses the read of the adds as JSON.
const NAMES: [&str; 4] = ["alpha", "beta", "12", "it's \"q\""];
const DIGESTS: [&str; 3] = ["d0", "d1", "7"];
const DRAFT_STATES: [&str; 3] = ["draft", "accepted", "declined"];
const SUBJECTS: [&str; 3] = [SCRIPT, SKILL, "script-dry-run"];

/// The outcomes: the codes, one code twice as text, the case that `LIKE`
/// takes and the prefix does not, and what is no code.
const OUTCOMES: [&str; 9] = [
    "exited 0",
    "exited 2",
    "exited 02",
    "exited -1",
    "Exited 5",
    "exited by a signal",
    "exited",
    "refused: exited 3",
    super::super::scripts::STARTED,
];

/// The drafts that a row can name. The last ones do not exist.
const DRAFTS: i64 = 10;

/// The times of the accepts and the runs, so a run is often at the very
/// time of the accept.
const TIMES: std::ops::Range<i64> = 0..4;

/// The rows of one store: drafts (name, state), scripts (kept, draft, time,
/// has a usage) by name, vets (subject, name, draft, digest), and runs
/// (name, outcome, time).
#[derive(Debug, Clone)]
struct Library {
    drafts: Vec<(usize, usize)>,
    scripts: Vec<(bool, i64, i64, bool)>,
    vets: Vec<(usize, usize, Option<i64>, usize)>,
    runs: Vec<(usize, usize, i64)>,
}

fn library() -> impl Strategy<Value = Library> {
    (
        prop::collection::vec((0..NAMES.len(), 0..DRAFT_STATES.len()), 0..8),
        prop::collection::vec(
            (any::<bool>(), 0..=DRAFTS, TIMES, any::<bool>()),
            NAMES.len(),
        ),
        prop::collection::vec(
            (
                0..SUBJECTS.len(),
                0..NAMES.len(),
                prop::option::of(1..=DRAFTS),
                0..DIGESTS.len(),
            ),
            0..32,
        ),
        prop::collection::vec((0..NAMES.len(), 0..OUTCOMES.len(), TIMES), 0..32),
    )
        .prop_map(|(drafts, scripts, vets, runs)| Library {
            drafts,
            scripts,
            vets,
            runs,
        })
}

/// A store that holds `library`. The rows go in as SQL, so they reach each
/// state, a `NULL` draft and a draft that is gone.
fn stores(library: &Library) -> SqliteStores {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores
        .write(|tx| {
            for (name, state) in &library.drafts {
                tx.execute(
                    "INSERT INTO script_drafts (name, runtime, description, code, status, \
                     created_ms) VALUES (?1, 'sh', 'd', 'c', ?2, 1)",
                    params![NAMES[*name], DRAFT_STATES[*state]],
                )?;
            }
            for (name, (kept, draft, at_ms, usage)) in NAMES.iter().zip(&library.scripts) {
                if *kept {
                    tx.execute(
                        "INSERT INTO scripts (name, runtime, description, file, sha256, \
                         accepted_ms, draft, usage) VALUES (?1, 'sh', 'd', 'f', 's', ?2, ?3, ?4)",
                        params![name, at_ms, draft, if *usage { "{}" } else { "" }],
                    )?;
                }
            }
            for (subject, name, draft, digest) in &library.vets {
                tx.execute(
                    "INSERT INTO skill_vets (subject, name, draft, digest, verdict, ops, prompt, \
                     model, at_ms) VALUES (?1, ?2, ?3, ?4, 'note', '[]', 'p', 'm', 1)",
                    params![SUBJECTS[*subject], NAMES[*name], draft, DIGESTS[*digest]],
                )?;
            }
            Ok(())
        })
        .unwrap();
    // The log writes the exit codes too, so the runs go through it.
    for (index, (name, outcome, at_ms)) in library.runs.iter().enumerate() {
        stores
            .record_script_run(&NewScriptRun {
                key: &format!("k{index}"),
                name: NAMES[*name],
                args: &[],
                stdin: None,
                run_id: "r",
                outcome: OUTCOMES[*outcome],
                duration_ms: 1,
                at_ms: *at_ms,
            })
            .unwrap();
    }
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
    /// another subject or another name, and drafts that are gone.
    #[test]
    fn a_read_of_every_item_answers_the_read_of_each(library in library()) {
        let stores = stores(&library);
        let scripts = stores.scripts().unwrap();
        let names: Vec<String> = scripts.iter().map(|script| script.name.clone()).collect();
        same(&names, stores.kept_script_exit_codes().unwrap(), |name| {
            let script = scripts.iter().find(|script| script.name == *name)?;
            if script.usage.is_empty() {
                return None;
            }
            let codes = stores.script_exit_codes(name, script.accepted_ms).unwrap();
            (!codes.is_empty()).then(|| codes.into_iter().collect())
        })?;
        let waiting: Vec<i64> =
            stores.script_drafts().unwrap().iter().map(|draft| draft.id).collect();
        same(&waiting, stores.waiting_script_vets().unwrap(), |draft| {
            stores.draft_vet(SCRIPT, *draft).unwrap()
        })?;
        let drafted = stores.drafted_script_vets().unwrap();
        same(&names, drafted, |name| {
            let draft = stores.kept_script_draft(name).unwrap()?;
            let text = KeptText { digest: "", draft: Some(draft) };
            Some(stores.kept_vet(SCRIPT, name, &text).unwrap())
        })?;
        for digest in DIGESTS {
            let adds: Vec<(&str, String)> =
                names.iter().map(|name| (name.as_str(), digest.to_owned())).collect();
            same(&names, stores.added_script_vets(&adds).unwrap(), |name| {
                stores.kept_vet(SCRIPT, name, &KeptText { digest, draft: None }).unwrap()
            })?;
        }
    }
}

#[test]
fn an_empty_store_answers_nothing() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.kept_script_exit_codes().unwrap(), HashMap::new());
    assert_eq!(stores.waiting_script_vets().unwrap(), HashMap::new());
    assert_eq!(stores.drafted_script_vets().unwrap(), HashMap::new());
    assert_eq!(stores.added_script_vets(&[]).unwrap(), HashMap::new());
}
