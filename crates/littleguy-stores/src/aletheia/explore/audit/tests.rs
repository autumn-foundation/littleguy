//! The `audit` view: Polygraph on the ends, replaces and disputes of the
//! store.

use std::sync::Arc;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope};
use autumn_harvest_agent::model::BoxFuture;
use littleguy_core::embed::{Embedder, HashingEmbedder};

use super::super::super::tests::{add, recall, remove, replace, scope, store};
use super::super::super::{Learned, TEST_HISTORY};
use super::*;

/// A fact that the owner keeps.
const GYM: &str = "Mark goes to the climbing gym in Lyon on Tuesday evenings";
/// A fact that shares nothing with [`GYM`].
const DEPLOY: &str = "the release server deploys new builds every Friday at noon";
/// A fact close to [`PARIS`]: the same subject and relation.
const ROME: &str = "Mark lives in a small flat in Rome near the river";
const PARIS: &str = "Mark lives in a small flat in Paris near the river";

fn audit(threshold: Option<f32>, limit: usize) -> Audit {
    Audit {
        scopes: recall("", Vec::new()),
        threshold,
        limit,
    }
}

async fn add_to(store: &AletheiaStores, block: &str, text: &str) {
    let op = MemoryOp::Add {
        block: block.to_owned(),
        text: text.to_owned(),
    };
    store
        .apply(&scope(), op, &EditKey::new(format!("add:{block}:{text}")))
        .await
        .unwrap();
}

/// Ends `old` of `block` with a remove, and links the current fact `by` of
/// the `memory` block to it, as the conflict check does.
async fn end(store: &AletheiaStores, block: &str, old: &str, by: &str) {
    let node = store
        .live_fact(&scope(), block, old)
        .await
        .unwrap()
        .unwrap();
    let op = MemoryOp::Remove {
        block: block.to_owned(),
        old: old.to_owned(),
    };
    store
        .apply(&scope(), op, &EditKey::new(format!("end:{old}")))
        .await
        .unwrap();
    assert!(store.link_end(node, &scope(), "memory", by).await.unwrap());
}

fn edges(audited: &Audited) -> Vec<(Checked, &str, &str)> {
    audited
        .flags
        .iter()
        .map(|flag| (flag.edge, flag.from.text.as_str(), flag.to.text.as_str()))
        .collect()
}

#[tokio::test]
async fn a_wrong_end_is_flagged_with_the_add_that_restores_it() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    add_to(&store, "memory", PARIS).await;
    add_to(&store, "memory", DEPLOY).await;
    add_to(&store, "memory", ROME).await;
    // A wrong end: the deploy has nothing to do with the gym.
    end(&store, "memory", GYM, DEPLOY).await;
    // A right end: Rome makes Paris false.
    end(&store, "memory", PARIS, ROME).await;
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!((found.checked, found.unchecked, found.more), (2, 0, 0));
    assert_eq!(edges(&found), vec![(Checked::Ends, DEPLOY, GYM)]);
    let flag = &found.flags[0];
    assert!(flag.from.current && !flag.to.current);
    assert!(flag.similarity < flag.threshold, "{flag:?}");
    assert!((flag.threshold - 0.5).abs() < f32::EPSILON);
    assert!((flag.from.score - flag.similarity).abs() < f32::EPSILON);
    assert_eq!((flag.by.clone(), flag.origin), (None, None));
    assert_eq!(
        flag.suggest,
        Some(MemoryOp::Add {
            block: String::from("memory"),
            text: String::from(GYM),
        })
    );
    assert_eq!(flag.why, WHY_RESTORE);
    // A threshold above the likeness of Rome and Paris flags both, and a
    // threshold past the range holds at its top.
    let strict = store.audit(&audit(Some(0.99), 10)).await.unwrap();
    assert_eq!(strict.flags.len(), 2, "{strict:?}");
    assert!(
        strict
            .flags
            .iter()
            .all(|flag| (flag.threshold - 0.9).abs() < f32::EPSILON)
    );
    // The limit keeps the newest edge, and counts the other.
    let one = store.audit(&audit(Some(0.99), 1)).await.unwrap();
    assert_eq!((one.flags.len(), one.more), (1, 1));
    assert_eq!(one.flags[0].from.text, ROME);
}

#[tokio::test]
async fn the_restore_of_an_entry_of_the_user_block_names_that_block() {
    let store = store().await;
    add_to(&store, "user", GYM).await;
    add_to(&store, "memory", DEPLOY).await;
    end(&store, "user", GYM, DEPLOY).await;
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(edges(&found), vec![(Checked::Ends, DEPLOY, GYM)]);
    assert_eq!(found.flags[0].to.block.as_deref(), Some("user"));
    assert_eq!(
        found.flags[0].suggest,
        Some(MemoryOp::Add {
            block: String::from("user"),
            text: String::from(GYM),
        })
    );
}

#[tokio::test]
async fn an_entry_that_is_back_in_the_memory_is_no_flag() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    add_to(&store, "memory", DEPLOY).await;
    end(&store, "memory", GYM, DEPLOY).await;
    assert_eq!(store.audit(&audit(None, 10)).await.unwrap().flags.len(), 1);
    // A restore dates the entry again and can tag it as outside text.
    let back =
        littleguy_core::held::with_tag(&littleguy_core::conflict::with_date(GYM, "2026-12-17"));
    add_to(&store, "memory", &back).await;
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(found.flags, Vec::new());
    assert_eq!(found.checked, 1);
}

#[tokio::test]
async fn an_end_that_a_current_fact_of_the_same_key_holds_suggests_nothing() {
    let store = store().await;
    let paris = "Mark | lives in | Paris (2026-11-01) [episodes: e1]";
    let lisbon = "Mark | lives in | Lisbon (2026-12-01) [episodes: e3]";
    let deploy = "Release | runs on | Friday noon (2026-12-02) [episodes: e2]";
    add_to(&store, "memory", paris).await;
    add_to(&store, "memory", deploy).await;
    end(&store, "memory", paris, deploy).await;
    add_to(&store, "memory", lisbon).await;
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(edges(&found), vec![(Checked::Ends, deploy, paris)]);
    assert_eq!(found.flags[0].suggest, None);
    assert_eq!(found.flags[0].why, WHY_SAME_KEY);
}

#[tokio::test]
async fn an_end_whose_fact_was_replaced_names_the_fact_that_took_its_place() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    add_to(&store, "memory", DEPLOY).await;
    end(&store, "memory", GYM, DEPLOY).await;
    let later = "the release server deploys new builds every Friday at two";
    store
        .apply(&scope(), replace(DEPLOY, later), &EditKey::new("later"))
        .await
        .unwrap();
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(edges(&found), vec![(Checked::Ends, DEPLOY, GYM)]);
    let flag = &found.flags[0];
    assert!(!flag.from.current);
    assert_eq!(flag.by.as_ref().map(|by| by.text.as_str()), Some(later));
    assert!(flag.suggest.is_some());
    // The replace itself is close, so it is no flag.
    assert!(found.flags.iter().all(|flag| flag.edge == Checked::Ends));
}

#[tokio::test]
async fn a_replace_by_an_edit_keeps_both_and_a_replace_by_the_pass_keeps_one() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    add_to(&store, "memory", ROME).await;
    // An edit that put something else in the place of the gym.
    store
        .apply(&scope(), replace(GYM, DEPLOY), &EditKey::new("tool:1"))
        .await
        .unwrap();
    // The pass rewrote Rome into something far from it.
    let far = "the cat sleeps on the warm windowsill all afternoon";
    store
        .apply(&scope(), replace(ROME, far), &EditKey::new("consolidate:1"))
        .await
        .unwrap();
    let found = store.audit(&audit(None, 10)).await.unwrap();
    let mut flags = found.flags.clone();
    flags.sort_by(|a, b| a.to.text.cmp(&b.to.text));
    assert_eq!(flags.len(), 2, "{flags:?}");
    let (gym, rome) = (&flags[0], &flags[1]);
    assert_eq!((gym.edge, gym.to.text.as_str()), (Checked::Replaces, GYM));
    assert_eq!(gym.origin, Some(Origin::Edit));
    assert_eq!(
        gym.suggest,
        Some(MemoryOp::Add {
            block: String::from("memory"),
            text: String::from(GYM),
        })
    );
    assert_eq!(gym.why, WHY_KEEP_BOTH);
    assert_eq!(
        (rome.edge, rome.to.text.as_str()),
        (Checked::Replaces, ROME)
    );
    assert_eq!(rome.origin, Some(Origin::Pass));
    assert_eq!((rome.suggest.clone(), rome.why), (None, WHY_PASS));
    // A later replace of the new version ends it. The old step says
    // nothing of the memory now, and the new step is close.
    let deploy2 = "the release server deploys new builds every Friday at one";
    store
        .apply(&scope(), replace(DEPLOY, deploy2), &EditKey::new("tool:2"))
        .await
        .unwrap();
    let after = store.audit(&audit(None, 10)).await.unwrap();
    assert!(
        after.flags.iter().all(|flag| flag.to.text != GYM),
        "{after:?}"
    );
}

#[tokio::test]
async fn a_dispute_between_findings_about_different_things_is_reported_with_no_edit() {
    let store = store().await;
    let research = recall("", Vec::new()).research;
    let finding = |label: &str, answer: &str| Learned::Finding {
        call: String::from("c1"),
        label: label.to_owned(),
        source: format!("https://{label}.example"),
        instruction: String::from("Say what each source says."),
        answer: answer.to_owned(),
        quote: None,
        sweep: String::from("one sweep"),
    };
    let items = vec![
        finding("a", "High tide at the cove is at noon on Sunday."),
        finding("b", "High tide at the cove is at two on Sunday."),
        finding("c", "Granite quarries closed in the valley after the war."),
    ];
    store.keep_research(&research, items).await.unwrap();
    let ids = store.unchecked_findings(&research).await.unwrap();
    let id = |label: &str| ids.iter().find(|f| f.label == label).unwrap().id;
    store.mark_contradiction(id("a"), id("b")).await.unwrap();
    store.mark_contradiction(id("a"), id("c")).await.unwrap();
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(found.checked, 2);
    assert_eq!(found.flags.len(), 1, "{found:?}");
    let flag = &found.flags[0];
    assert_eq!(flag.edge, Checked::Contradicts);
    assert!(flag.to.text.contains("Granite"), "{flag:?}");
    assert_eq!((flag.suggest.clone(), flag.why), (None, WHY_FINDINGS));
}

#[tokio::test]
async fn audit_never_reads_a_scope_that_the_call_does_not_ask() {
    let store = store().await;
    let unasked = MemoryScope::new("agent:assistant/unasked");
    for text in [GYM, DEPLOY] {
        let op = MemoryOp::Add {
            block: String::from("memory"),
            text: text.to_owned(),
        };
        store
            .apply(&unasked, op, &EditKey::new(format!("u:{text}")))
            .await
            .unwrap();
    }
    let node = store
        .live_fact(&unasked, "memory", GYM)
        .await
        .unwrap()
        .unwrap();
    store
        .apply(&unasked, remove(GYM), &EditKey::new("u:end"))
        .await
        .unwrap();
    assert!(
        store
            .link_end(node, &unasked, "memory", DEPLOY)
            .await
            .unwrap()
    );
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(found, Audited::default());
    // The same call over that scope finds the wrong end.
    let mut theirs = audit(None, 10);
    theirs.scopes.facts = unasked;
    assert_eq!(store.audit(&theirs).await.unwrap().flags.len(), 1);
}

/// The hashing embedder, but a text with `zero` gets a vector of zeros, and
/// a text with `short` gets a vector of the wrong size.
#[derive(Debug)]
struct Odd(HashingEmbedder);

impl Embedder for Odd {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn dimensions(&self) -> u32 {
        self.0.dimensions()
    }

    fn embed<'a>(
        &'a self,
        texts: &'a [String],
    ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
        Box::pin(async move {
            let mut vectors = self.0.embed(texts).await?;
            for (text, vector) in texts.iter().zip(&mut vectors) {
                if text.contains("zero") {
                    vector.fill(0.0);
                } else if text.contains("short") {
                    vector.truncate(3);
                }
            }
            Ok(vectors)
        })
    }
}

#[tokio::test]
async fn an_end_with_no_vector_to_check_is_counted_and_never_flagged() {
    let store =
        AletheiaStores::open_in_memory(Arc::new(Odd(HashingEmbedder::new(64))), TEST_HISTORY)
            .await
            .unwrap();
    let zero = "a zero vector would score as nothing alike";
    let short = "a short vector waits for the background fill";
    for text in [GYM, DEPLOY, zero, short] {
        add_to(&store, "memory", text).await;
    }
    end(&store, "memory", zero, DEPLOY).await;
    end(&store, "memory", short, DEPLOY).await;
    end(&store, "memory", GYM, DEPLOY).await;
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!((found.checked, found.unchecked), (1, 2));
    assert_eq!(edges(&found), vec![(Checked::Ends, DEPLOY, GYM)]);
}

#[tokio::test]
async fn an_empty_memory_has_nothing_to_audit() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    assert_eq!(
        store.audit(&audit(None, 10)).await.unwrap(),
        Audited::default()
    );
}

#[test]
fn a_threshold_is_held_in_its_range() {
    let ask = |threshold| audit(threshold, 10);
    assert_eq!(threshold_of(Checked::Ends, &ask(None)), 500);
    assert_eq!(threshold_of(Checked::Replaces, &ask(None)), 400);
    assert_eq!(threshold_of(Checked::Contradicts, &ask(None)), 500);
    assert_eq!(threshold_of(Checked::Replaces, &ask(Some(0.65))), 650);
    assert_eq!(threshold_of(Checked::Ends, &ask(Some(0.0))), 200);
    assert_eq!(threshold_of(Checked::Ends, &ask(Some(1.0))), 900);
    assert_eq!(threshold_of(Checked::Ends, &ask(Some(f32::NAN))), 200);
}

#[test]
fn an_entry_matches_its_restore_with_no_date_and_with_the_tag() {
    let dated = littleguy_core::conflict::with_date(GYM, "2026-12-17");
    assert_eq!(normal(GYM), normal(&dated));
    assert_eq!(normal(GYM), normal(&littleguy_core::held::with_tag(&dated)));
    assert_ne!(normal(GYM), normal(DEPLOY));
}

#[tokio::test]
async fn a_restored_entry_that_ends_again_on_purpose_brings_back_no_flag() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    add_to(&store, "memory", DEPLOY).await;
    end(&store, "memory", GYM, DEPLOY).await;
    // The owner puts the entry back, then drops it on purpose.
    store
        .apply(&scope(), add(GYM), &EditKey::new("back"))
        .await
        .unwrap();
    store
        .apply(&scope(), remove(GYM), &EditKey::new("quit the gym"))
        .await
        .unwrap();
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(found.flags, Vec::new(), "{found:?}");
    assert_eq!(found.checked, 1);
}

#[tokio::test]
async fn a_replace_by_an_edit_of_one_key_suggests_nothing() {
    let store = store().await;
    let paris = "Mark | lives in | Paris (2026-11-01) [episodes: e1]";
    let boat = "Mark | lives in | a houseboat moored on the old canal (2026-12-01) [episodes: e3]";
    add_to(&store, "memory", paris).await;
    store
        .apply(&scope(), replace(paris, boat), &EditKey::new("tool:1"))
        .await
        .unwrap();
    let found = store.audit(&audit(Some(0.9), 10)).await.unwrap();
    assert_eq!(edges(&found), vec![(Checked::Replaces, boat, paris)]);
    let flag = &found.flags[0];
    assert_eq!(flag.origin, Some(Origin::Edit));
    assert_eq!((flag.suggest.clone(), flag.why), (None, WHY_SAME_KEY));
}

#[tokio::test]
async fn the_fact_that_stands_now_is_found_along_a_chain_of_at_most_eight_replaces() {
    let store = store().await;
    add_to(&store, "memory", GYM).await;
    add_to(&store, "memory", DEPLOY).await;
    end(&store, "memory", GYM, DEPLOY).await;
    let version = |n: usize| format!("{DEPLOY} v{n}");
    let mut last = String::from(DEPLOY);
    for n in 1..=8 {
        store
            .apply(
                &scope(),
                replace(&last, &version(n)),
                &EditKey::new(format!("v{n}")),
            )
            .await
            .unwrap();
        last = version(n);
    }
    let found = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(edges(&found), vec![(Checked::Ends, DEPLOY, GYM)]);
    assert_eq!(
        found.flags[0].by.as_ref().map(|by| by.text.clone()),
        Some(version(8))
    );
    // A ninth replace puts the current fact past the hops of the walk.
    store
        .apply(&scope(), replace(&last, &version(9)), &EditKey::new("v9"))
        .await
        .unwrap();
    let far = store.audit(&audit(None, 10)).await.unwrap();
    assert_eq!(edges(&far), vec![(Checked::Ends, DEPLOY, GYM)]);
    assert_eq!(far.flags[0].by, None);
}

#[test]
fn an_entry_of_a_block_that_held_writes_do_not_guard_gets_no_edit() {
    let row = |text: &str, block: &str| Recalled {
        kind: RecallKind::Fact,
        text: text.to_owned(),
        block: Some(block.to_owned()),
        name: None,
        score: 0.1,
        at_ms: 1,
        current: false,
        undated: false,
        grounding: None,
        via: None,
    };
    let raw = Raw {
        edge: Checked::Ends,
        source: 2,
        target: 1,
        head: None,
        similarity: 0.1,
        threshold: 500,
        origin: None,
    };
    let current = BTreeMap::new();
    assert_eq!(
        suggest(&raw, &row(DEPLOY, "memory"), &row(GYM, "scratch"), &current),
        (None, WHY_UNGUARDED)
    );
    assert_eq!(
        suggest(&raw, &row(DEPLOY, "memory"), &row(GYM, "user"), &current).1,
        WHY_RESTORE
    );
}
