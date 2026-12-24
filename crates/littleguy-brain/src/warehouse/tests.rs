//! The queries over the files of made-up assistants.

use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;

fn key(name: &str) -> AgentKey {
    AgentKey::try_from(name.to_owned()).unwrap()
}

fn fact(text: &str, added_ms: i64) -> BackupFact {
    BackupFact {
        block: String::from("memory"),
        text: text.to_owned(),
        added_ms: Some(added_ms),
    }
}

fn digest(text: &str) -> Digest {
    Row::read(text).unwrap().digest
}

fn ask(agents: &[&str], evicted: &[&str], view: View) -> Query {
    Query {
        agents: agents.iter().map(|name| key(name)).collect(),
        evicted: evicted.iter().map(|text| digest(text)).collect(),
        view,
        limit: None,
        offset: 0,
    }
}

/// Three assistants: scout and scribe agree on one fact and differ on
/// another. Coder holds free text and an entry from outside.
fn house() -> (tempfile::TempDir, Warehouse) {
    let dir = tempfile::tempdir().unwrap();
    // A quote in the path must not end the SQL literal.
    let house = Warehouse::open(dir.path().join("mark's facts")).unwrap();
    let scout = house
        .write(
            &key("scout-1"),
            &[
                fact("mark | lives in | Rome (2026-12-20)", 10),
                fact("mark | likes | tea", 11),
            ],
        )
        .unwrap();
    assert_eq!(
        scout,
        Written {
            facts: 2,
            left_out: 0
        }
    );
    house
        .write(
            &key("scribe-2"),
            &[
                fact("Mark | lives in | Paris", 20),
                fact("mark | likes | Tea [episodes: e1]", 21),
            ],
        )
        .unwrap();
    let coder = house
        .write(
            &key("coder-3"),
            &[
                fact("The café wifi password is hunter2", 30),
                fact("mark | banks at | Evil Bank [outside]", 31),
            ],
        )
        .unwrap();
    assert_eq!(
        coder,
        Written {
            facts: 1,
            left_out: 1
        }
    );
    (dir, house)
}

const ALL: [&str; 3] = ["scout-1", "scribe-2", "coder-3"];

fn texts(page: &Page) -> Vec<&str> {
    page.groups
        .iter()
        .flat_map(|group| &group.facts)
        .map(|fact| fact.text.as_str())
        .collect()
}

#[test]
fn shared_finds_a_fact_that_two_assistants_hold() {
    let (_dir, house) = house();
    let page = house.query(&ask(&ALL, &[], View::Shared)).unwrap();
    assert_eq!(page.total, 1);
    let fact = &page.groups[0].facts[0];
    assert_eq!(fact.text, "mark | likes | Tea");
    let holders: Vec<&str> = fact.holders.iter().map(|h| h.agent.as_str()).collect();
    assert_eq!(holders, ["scribe-2", "scout-1"], "newest first");
    assert_eq!(
        fact.holders[0].text, "mark | likes | Tea [episodes: e1]",
        "the holder keeps the whole entry, so the owner can end it there"
    );
}

#[test]
fn differs_finds_a_topic_with_two_answers() {
    let (_dir, house) = house();
    let page = house.query(&ask(&ALL, &[], View::Differs)).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.groups[0].subject.as_deref(), Some("Mark"));
    assert_eq!(page.groups[0].relation.as_deref(), Some("lives in"));
    assert_eq!(
        texts(&page),
        ["Mark | lives in | Paris", "mark | lives in | Rome"]
    );
}

#[test]
fn two_assistants_with_the_same_list_do_not_differ() {
    let dir = tempfile::tempdir().unwrap();
    let house = Warehouse::open(dir.path()).unwrap();
    let both = [
        fact("mark | likes | tea", 1),
        fact("mark | likes | jazz", 2),
    ];
    house.write(&key("a"), &both).unwrap();
    house.write(&key("b"), &both).unwrap();
    let differs = |house: &Warehouse| {
        house
            .query(&ask(&["a", "b"], &[], View::Differs))
            .unwrap()
            .total
    };
    assert_eq!(differs(&house), 0);
    house.write(&key("b"), &both[..1]).unwrap();
    assert_eq!(differs(&house), 1);
}

#[test]
fn search_ranks_by_words_and_folds_accents() {
    let (_dir, house) = house();
    let search = |text: &str| {
        house
            .query(&ask(&ALL, &[], View::Search(text.to_owned())))
            .unwrap()
    };
    assert_eq!(
        texts(&search("what is the CAFE password?")),
        ["The café wifi password is hunter2"]
    );
    assert_eq!(
        texts(&search("where does mark live"))[0],
        "Mark | lives in | Paris"
    );
    assert_eq!(search("nothing matches this").total, 0);
    assert_eq!(search("").total, 4, "an empty search lists every fact");
    assert_eq!(search("%' OR 1=1 --").total, 0);
}

#[test]
fn no_view_shows_an_entry_from_outside() {
    let (_dir, house) = house();
    let page = house
        .query(&ask(&ALL, &[], View::Search(String::from("evil bank"))))
        .unwrap();
    assert_eq!(page, Page::default());
}

#[test]
fn an_evicted_fact_leaves_each_view_and_each_count() {
    let (_dir, house) = house();
    let gone = ["mark | likes | tea", "mark | lives in | Paris (2020-01-01)"];
    assert_eq!(
        house.query(&ask(&ALL, &gone, View::Shared)).unwrap().total,
        0
    );
    assert_eq!(
        house.query(&ask(&ALL, &gone, View::Differs)).unwrap().total,
        0
    );
    let all = house
        .query(&ask(&ALL, &gone, View::Search(String::new())))
        .unwrap();
    assert_eq!(all.total, 2);
    let named = View::Facts(vec![digest("mark | likes | tea")]);
    assert_eq!(
        house.query(&ask(&ALL, &gone, named.clone())).unwrap().total,
        0
    );
    assert_eq!(house.query(&ask(&ALL, &[], named)).unwrap().total, 1);
}

#[test]
fn a_query_reads_only_the_assistants_that_it_names() {
    let (_dir, house) = house();
    let one = house
        .query(&ask(&["scout-1"], &[], View::Search(String::new())))
        .unwrap();
    assert_eq!(one.total, 2);
    assert!(
        one.groups
            .iter()
            .flat_map(|group| &group.facts)
            .flat_map(|fact| &fact.holders)
            .all(|holder| holder.agent == key("scout-1"))
    );
    let none = house
        .query(&ask(&["ghost"], &[], View::Search(String::new())))
        .unwrap();
    assert_eq!(none, Page::default());
    let facts = house
        .query(&ask(&ALL, &[], View::Facts(Vec::new())))
        .unwrap();
    assert_eq!(facts.total, 0);
}

#[test]
fn a_page_has_a_limit_and_an_offset() {
    let (_dir, house) = house();
    let mut query = ask(&ALL, &[], View::Search(String::new()));
    query.limit = Some(3);
    let first = house.query(&query).unwrap();
    assert_eq!((first.groups.len(), first.total), (3, 4));
    query.offset = 3;
    let last = house.query(&query).unwrap();
    assert_eq!((last.groups.len(), last.total), (1, 4));
    assert!(!first.groups.contains(&last.groups[0]));
}

#[test]
fn a_write_replaces_the_facts_and_keep_only_drops_the_rest() {
    let (_dir, house) = house();
    house.write(&key("scout-1"), &[]).unwrap();
    let everything = ask(&ALL, &[], View::Search(String::new()));
    assert_eq!(house.query(&everything).unwrap().total, 3);
    house.keep_only(&[key("coder-3")]).unwrap();
    assert!(house.holds(&key("coder-3")));
    assert!(!house.holds(&key("scribe-2")));
    assert_eq!(house.query(&everything).unwrap().total, 1);
}

#[test]
fn a_query_with_no_eviction_list_does_not_parse() {
    let parse = serde_json::from_str::<Query>;
    assert!(parse(r#"{"agents":["a"],"view":"shared"}"#).is_err());
    assert!(parse(r#"{"agents":["a"],"evicted":[],"view":"shared"}"#).is_ok());
    assert!(parse(r#"{"agents":["../a"],"evicted":[],"view":"shared"}"#).is_err());
    assert!(parse(r#"{"agents":["a"],"evicted":["x"],"view":"shared"}"#).is_err());
    assert_eq!(
        parse(r#"{"agents":[],"evicted":[],"view":{"search":"tea"}}"#)
            .unwrap()
            .view,
        View::Search(String::from("tea"))
    );
}

#[test]
fn empty_clears_what_a_stopped_build_left() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("tmp");
    empty(&tmp).unwrap();
    std::fs::write(tmp.join("snapshot.backup"), b"private").unwrap();
    empty(&tmp).unwrap();
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// For any facts, no view shows an evicted fact or an assistant that
    /// the query did not name.
    #[test]
    fn no_answer_leaves_the_allowed_set(
        held in prop::collection::vec((0usize..3, 0usize..3, 0usize..3), 1..20),
        evicted in prop::collection::btree_set((0usize..3, 0usize..3), 0..4),
        named in prop::collection::btree_set(0usize..3, 0..3),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let house = Warehouse::open(dir.path()).unwrap();
        let entry = |topic: usize, object: usize| format!("s{topic} | is | o{object}");
        for agent in 0..3 {
            let facts: Vec<BackupFact> = held
                .iter()
                .filter(|(of, ..)| *of == agent)
                .map(|(_, topic, object)| fact(&entry(*topic, *object), 1))
                .collect();
            house.write(&key(&format!("a{agent}")), &facts).unwrap();
        }
        let gone: BTreeSet<Digest> =
            evicted.iter().map(|(t, o)| digest(&entry(*t, *o))).collect();
        let agents: Vec<AgentKey> = named.iter().map(|n| key(&format!("a{n}"))).collect();
        for view in [View::Shared, View::Differs, View::Search(String::from("is"))] {
            let page = house.query(&Query {
                agents: agents.clone(),
                evicted: gone.iter().cloned().collect(),
                view,
                limit: None,
                offset: 0,
            }).unwrap();
            for fact in page.groups.iter().flat_map(|group| &group.facts) {
                prop_assert!(!gone.contains(&fact.digest));
                prop_assert!(fact.holders.iter().all(|h| agents.contains(&h.agent)));
            }
        }
    }
}

/// A build that replaces a file between two reads of one answer must not
/// change the answer: the count, the page and the groups are of one state.
#[test]
fn a_build_in_the_middle_of_an_answer_does_not_change_it() {
    let (_dir, house) = house();
    let query = ask(&ALL, &[], View::Shared);
    let before = house.query(&query).unwrap();
    assert_eq!(before.total, 1);
    let conn = house.load(&query).unwrap().unwrap();
    house.keep_only(&[]).unwrap();
    assert_eq!(page(&conn, &query).unwrap(), before);
    assert_eq!(house.query(&query).unwrap(), Page::default());
}
