//! The fold keeps one fact as one, and two facts as two.

use proptest::prelude::*;

use super::*;

fn digest(entry: &str) -> Digest {
    Row::read(entry).unwrap().digest
}

#[test]
fn a_date_a_case_and_an_episode_list_do_not_change_the_digest() {
    let plain = digest("Mark | lives in | Rome");
    for same in [
        "mark | lives in | Rome (2026-12-20)",
        "Mark  |  Lives in | rome.",
        "Mark | lives in | Rome (2026-12-20) [episodes: e1, e2]",
        "Mark | lives in | Rome [episodes: e9]",
    ] {
        assert_eq!(digest(same), plain, "{same}");
    }
}

#[test]
fn the_order_of_a_list_does_not_count() {
    assert_eq!(
        digest("mark | likes | tea; coffee"),
        digest("mark | likes | Coffee; tea")
    );
    assert_ne!(
        digest("mark | likes | tea; coffee"),
        digest("mark | likes | tea")
    );
}

#[test]
fn a_sign_that_changes_the_meaning_changes_the_digest() {
    for (a, b) in [
        ("mark | writes | C", "mark | writes | C++"),
        ("C | supports | pointers", "C++ | supports | pointers"),
        ("room | is at | 5", "room | is at | -5"),
        ("Mark likes tea", "Mark likes tea?"),
        ("mark | lives in | Rome", "mark | works in | Rome"),
        ("mark | lives in | Rome", "ana | lives in | Rome"),
        ("price | is | 1.5", "price | is | 15"),
    ] {
        assert_ne!(digest(a), digest(b), "{a} / {b}");
    }
}

#[test]
fn a_keyed_fact_has_a_topic_and_free_text_has_none() {
    let rome = Row::read("Mark | lives in | Rome").unwrap();
    let paris = Row::read("mark | lives in | Paris").unwrap();
    assert_eq!(rome.topic, paris.topic);
    assert_ne!(rome.digest, paris.digest);
    assert_eq!(rome.subject.as_deref(), Some("Mark"));
    assert_eq!(rome.relation.as_deref(), Some("lives in"));
    assert_eq!(Row::read("Mark likes tea").unwrap().topic, None);
    // The key of an entity drops the signs, so a topic does not use it.
    let topic = |entry| Row::read(entry).unwrap().topic;
    assert_ne!(topic("C | is | old"), topic("C# | is | new"));
}

#[test]
fn an_entry_from_outside_text_never_becomes_a_row() {
    for entry in [
        "mark | lives in | Rome [outside]",
        "mark | lives in | Rome (2026-12-20) [outside] [episodes: e1]",
        "mark | lives in | Rome [outside] (2026-12-20)",
        "[outside]",
        "   ",
    ] {
        assert_eq!(Row::read(entry), None, "{entry}");
    }
    let tagged = held::with_tag("mark | lives in | Rome [episodes: e1]");
    assert_eq!(Row::read(&tagged), None);
}

#[test]
fn a_question_keeps_only_the_words_that_a_fact_can_hold() {
    assert_eq!(
        terms("What is the Wi-Fi password?"),
        ["wi", "fi", "password"]
    );
    assert_eq!(terms("Where does José live"), ["jose", "live"]);
    assert_eq!(terms("who is it"), ["who", "is", "it"]);
    assert_eq!(terms(" ?! "), Vec::<String>::new());
    let long: Vec<String> = (0..40).map(|n| format!("w{n}")).collect();
    assert_eq!(terms(&long.join(" ")).len(), MAX_TERMS);
}

#[test]
fn only_a_digest_reads_as_one() {
    let good = digest("Mark likes tea");
    assert_eq!(Digest::try_from(good.as_str().to_owned()), Ok(good));
    for bad in ["", "abc", &"A".repeat(64), &"g".repeat(64), &"a".repeat(65)] {
        assert_eq!(Digest::try_from(bad.to_owned()), Err(BadDigest));
    }
}

proptest! {
    /// No text makes the reader panic, and a tagged entry never passes.
    #[test]
    fn no_tagged_entry_becomes_a_row(text in ".{0,80}") {
        prop_assert_eq!(Row::read(&held::with_tag(&text)), None);
        let _ = Row::read(&text);
        let _ = terms(&text);
    }

    /// A new date keeps the digest, so an evicted fact stays evicted.
    #[test]
    fn a_new_date_keeps_the_digest(
        subject in "[a-zA-Z]{1,12}",
        relation in "[a-z]{1,8}( [a-z]{1,8})?",
        object in "[a-zA-Z0-9+#]{1,12}",
        day in 10u32..29,
    ) {
        let entry = format!("{subject} | {relation} | {object}");
        let dated = format!("{entry} (2026-12-{day}) [episodes: e{day}]");
        prop_assert_eq!(digest(&entry), digest(&dated));
    }
}
