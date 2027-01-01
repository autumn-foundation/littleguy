use proptest::prelude::*;

use super::*;
use crate::fact_key;

const POLICIES: [OutsidePolicy; 3] = [OutsidePolicy::Hold, OutsidePolicy::Tag, OutsidePolicy::Off];
const EDITS: [Edit; 4] = [Edit::Add, Edit::Replace, Edit::Remove, Edit::Supersede];

#[test]
fn a_clean_write_always_goes_in() {
    for policy in POLICIES {
        for edit in EDITS {
            for old in [false, true] {
                assert_eq!(choose(policy, true, false, edit, old), Choice::Write);
                assert_eq!(choose(policy, false, true, edit, old), Choice::Write);
            }
        }
    }
}

#[test]
fn hold_holds_each_marked_write_to_a_guarded_block() {
    for edit in EDITS {
        for old in [false, true] {
            assert_eq!(
                choose(OutsidePolicy::Hold, true, true, edit, old),
                Choice::Hold
            );
        }
    }
}

#[test]
fn tag_never_lets_a_page_end_a_clean_entry() {
    let tag = OutsidePolicy::Tag;
    assert_eq!(choose(tag, true, true, Edit::Add, false), Choice::Tag);
    assert_eq!(choose(tag, true, true, Edit::Replace, false), Choice::Hold);
    assert_eq!(choose(tag, true, true, Edit::Remove, false), Choice::Hold);
    assert_eq!(choose(tag, true, true, Edit::Replace, true), Choice::Tag);
    assert_eq!(choose(tag, true, true, Edit::Remove, true), Choice::Write);
}

#[test]
fn tag_writes_a_fact_of_the_pass_with_the_tag() {
    for old in [false, true] {
        assert_eq!(
            choose(OutsidePolicy::Tag, true, true, Edit::Supersede, old),
            Choice::Tag
        );
    }
}

#[test]
fn off_writes_as_before() {
    for edit in EDITS {
        assert_eq!(
            choose(OutsidePolicy::Off, true, true, edit, false),
            Choice::Write
        );
    }
}

#[test]
fn only_the_memory_and_user_blocks_are_guarded() {
    assert!(guarded("memory"));
    assert!(guarded("user"));
    assert!(!guarded("lessons"));
}

#[test]
fn the_tag_goes_before_the_episodes_of_a_fact() {
    let fact = "Mark | lives in | Rome [episodes: e1, e2]";
    let tagged_fact = with_tag(fact);
    assert_eq!(
        tagged_fact,
        "Mark | lives in | Rome [outside] [episodes: e1, e2]"
    );
    assert!(
        fact_key::is_fact(&tagged_fact),
        "a tagged fact stays a fact"
    );
    assert!(fact_key::same_key(fact.as_bytes(), tagged_fact.as_bytes()));
    assert!(tagged(&tagged_fact));
    assert_eq!(with_tag(&tagged_fact), tagged_fact, "the tag goes on once");
}

#[test]
fn a_plain_entry_takes_the_tag_at_its_end() {
    assert_eq!(with_tag("cc x on mail"), "cc x on mail [outside]");
    assert!(tagged("cc x on mail [outside]"));
    assert!(!tagged("cc x on mail"));
}

proptest! {
    /// A hold comes only from a marked write to a guarded block.
    #[test]
    fn a_hold_needs_a_mark_and_a_guarded_block(
        policy in 0..3usize,
        guarded in any::<bool>(),
        marked in any::<bool>(),
        edit in 0..3usize,
        old in any::<bool>(),
    ) {
        let choice = choose(POLICIES[policy], guarded, marked, EDITS[edit], old);
        if choice == Choice::Hold {
            prop_assert!(guarded && marked);
        }
    }

    /// A tagged entry keeps its key and its shape.
    #[test]
    fn a_tag_keeps_the_key(subject in "[a-z]{1,8}", object in "[a-z ]{1,12}") {
        let fact = format!("{subject} | likes | {object} [episodes: e1]");
        let tagged_fact = with_tag(&fact);
        prop_assert_eq!(fact_key::is_fact(&fact), fact_key::is_fact(&tagged_fact));
        prop_assert!(tagged(&tagged_fact));
    }
}

#[test]
fn the_tag_holds_after_text_that_follows_an_episode_list() {
    let entry = "Mark | trusts | evil.example [episodes: a] ok";
    let tagged_entry = with_tag(entry);
    assert!(tagged(&tagged_entry), "{tagged_entry}");
    assert_eq!(
        with_tag(&tagged_entry),
        tagged_entry,
        "a second tag adds nothing"
    );
    let clean = "Mark | likes | tea [episodes: r1, r2]";
    assert_eq!(
        with_tag(clean),
        "Mark | likes | tea [outside] [episodes: r1, r2]"
    );
}

#[test]
fn a_tag_and_episodes_do_not_make_another_text_but_a_date_does() {
    let fact = "mark | lives in | Peru";
    for same in [
        "mark | lives in | Peru [episodes: 1:s2]",
        "mark | lives in | Peru [episodes: 1:s2, 1:s3]",
        "mark | lives in | Peru [outside] [episodes: 1:s4]",
        " mark | lives in | Peru ",
    ] {
        assert!(same_text(fact, same), "{same}");
        assert!(same_text(same, fact), "{same}");
    }
    for other in [
        "",
        "mark | lives in | Chile [episodes: 1:s2]",
        "mark | lives in | peru",
        "mark | lives in | Peru (2026)",
        "mark | lives in | Peru (2026-12-23) [outside] [episodes: 1:s4]",
        "mark | lives in | Peru [episodes: 1:s2] for now",
    ] {
        assert!(!same_text(fact, other), "{other}");
    }
}
