use proptest::prelude::*;

use super::*;
use crate::fact_key;

const FACT: &str = "mark | lives in | Rome [episodes: 1:s1]";

#[test]
fn a_dated_fact_is_a_fact_with_its_key() {
    let dated = with_date(FACT, "2026-12-11");
    assert_eq!(
        dated,
        "mark | lives in | Rome (2026-12-11) [episodes: 1:s1]"
    );
    assert!(fact_key::is_fact(&dated));
    assert!(fact_key::same_fact(&dated, FACT));
    assert_eq!(date_of(&dated), Some("2026-12-11"));
}

#[test]
fn a_deadline_survives_the_write_date() {
    for entry in [
        "Renew (2027-03-01)",
        "lease | ends | Monday (2027-03-01) [outside] [episodes: 1:s1]",
    ] {
        for day in ["2026-12-25", "2027-03-01"] {
            let dated = with_date(entry, day);
            assert_eq!(date_of(&dated), Some(day));
            assert_eq!(without_date(&dated), entry);
        }
    }
}

#[test]
fn the_date_goes_before_the_tag() {
    let tagged = "mark | lives in | Rome [outside] [episodes: 1:s1]";
    let dated = with_date(tagged, "2026-12-11");
    assert_eq!(
        dated,
        "mark | lives in | Rome (2026-12-11) [outside] [episodes: 1:s1]"
    );
    assert!(crate::held::tagged(&dated));
    assert_eq!(
        with_date("mark likes tea", "2026-12-11"),
        "mark likes tea (2026-12-11)"
    );
    assert_eq!(
        with_date("x [outside]", "2026-12-11"),
        "x (2026-12-11) [outside]"
    );
    assert_eq!(date_of("no date here"), None);
    assert_eq!(date_of("odd (abcd-ef-gh)"), None);
}

#[test]
fn the_gate_makes_no_call_with_no_candidate() {
    assert!(!needs_call(0));
    assert!(needs_call(1));
    assert!(may_end(false, false));
    assert!(may_end(true, true));
    assert!(!may_end(true, false), "a page never ends a clean entry");
    assert_eq!(batch(25, 20), 20);
    assert_eq!(batch(3, 20), 3);
    assert!(!retires(2));
    assert!(retires(MAX_ERRORS));
}

#[test]
fn the_answer_names_candidates() {
    assert_eq!(named("[\"c2\"]", 3), Some(vec![1]));
    assert_eq!(named("ends: [\"c1\", \"c3\", \"c1\"]", 3), Some(vec![0, 2]));
    assert_eq!(named("[]", 3), Some(Vec::new()));
    assert_eq!(named("none", 3), None);
    assert_eq!(
        named("[\"c4\"]", 3),
        None,
        "an id out of range is no answer"
    );
    assert_eq!(named("[\"x\"]", 3), None);
}

#[test]
fn words_overlap() {
    let rome = "mark | lives in | Rome (2026-12-11) [episodes: a]";
    assert!((word_overlap(rome, "Mark lives in Paris") - 2.0 / 3.0).abs() < 1e-9);
    assert!(word_overlap(rome, "the sky") < f64::EPSILON);
    assert!(word_overlap("", rome) < f64::EPSILON);
}

proptest! {
    #[test]
    fn dating_keeps_the_key_and_the_tail(text in "[a-z ]{1,20}", day in 1u8..28) {
        let fact = format!("mark | likes | {text} [episodes: 1:s1]");
        let date = format!("2026-12-{day:02}");
        let dated = with_date(&fact, &date);
        prop_assert_eq!(fact_key::is_fact(&dated), fact_key::is_fact(&fact));
        prop_assert!(dated.ends_with(" [episodes: 1:s1]"));
        prop_assert_eq!(date_of(&dated), Some(date.as_str()));
        prop_assert_eq!(without_date(&dated), fact);
    }

    #[test]
    fn a_batch_is_bounded_and_moves(backlog in 0u64..1000, checks in 1u64..100) {
        let n = batch(backlog, checks);
        prop_assert!(n <= checks);
        prop_assert!(n <= backlog);
        prop_assert!(backlog == 0 || n >= 1);
    }
}

/// Issue 332: `lg.toml.example` says that the hashing embedder scores a
/// changed fact under the default floor, and over 0.35.
#[test]
fn the_hashing_embedder_needs_a_lower_floor_than_the_default() {
    use crate::embed::{HashingEmbedder, cosine};
    let embedder = HashingEmbedder::default();
    let older = "snag | lives in | Berlin (2026-12-12) [episodes: 1:s1]";
    for newer in [
        "snag lives in Paris",
        "snag | lives in | Paris [episodes: 1:s2]",
    ] {
        let score = f64::from(cosine(&embedder.vector(newer), &embedder.vector(older)));
        let floor = f64::from(super::DEFAULT_FLOOR_PERMILLE) / 1000.0;
        assert!(score < floor, "{newer}: {score}");
        assert!(score > 0.35, "{newer}: {score}");
        assert!(super::word_overlap(newer, older) > floor, "{newer}");
    }
}

#[test]
fn the_body_of_an_entry_has_no_date_no_tag_and_no_episodes() {
    for (entry, body) in [
        ("Mark likes tea", "Mark likes tea"),
        ("Mark likes tea (2026-12-01)", "Mark likes tea"),
        (
            "Mark likes tea (2026-12-01) [episodes: 4, 5]",
            "Mark likes tea",
        ),
        ("Mark likes tea (2026-12-01) [outside]", "Mark likes tea"),
        ("the port is (8080)", "the port is (8080)"),
        ("", ""),
    ] {
        assert_eq!(super::body(entry), body, "{entry}");
    }
}
