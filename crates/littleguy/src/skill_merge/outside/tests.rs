use littleguy_core::skill_gate::{Check, EvalCase};
use littleguy_core::skill_overlap::{Record, Step};
use littleguy_stores::SqliteStores;
use littleguy_stores::skill_drafts::{DraftEvals, DraftShape};

use super::{Ask, asks, decline, digest, due, label, plan, refusal, take};
use crate::protocol::OutsideSource;
use crate::skill_merge::{MergeAsk, MergeContext, MergeSection};
use crate::skills::Skill;

fn record(trigger: &str) -> Record {
    Record {
        trigger: trigger.to_owned(),
        steps: vec![Step {
            verb: String::from("read the log"),
            tools: vec![String::from("ci_logs")],
        }],
        check: String::from("it is green"),
        boundary: String::from("not for flakes"),
    }
}

fn case(task: &str) -> EvalCase {
    EvalCase {
        task: task.to_owned(),
        checks: vec![Check::Contains(String::from("green"))],
        differs: None,
    }
}

fn source(agent: &str, name: &str, here: bool) -> OutsideSource {
    OutsideSource {
        agent: agent.to_owned(),
        name: name.to_owned(),
        description: format!("Fix CI, as {agent} does."),
        body: String::from("## Fix\n\nRead the log."),
        record: record(name),
        kept_mean: Some(800),
        cases: vec![case(&format!("{agent} case"))],
        here,
    }
}

/// One skill of this agent, `ana/fix-ci`, and one of `bo` with the same
/// name.
fn pair() -> Vec<OutsideSource> {
    vec![source("ana", "fix-ci", true), source("bo", "fix-ci", false)]
}

fn present() -> Vec<String> {
    vec![String::from("fix-ci"), String::from("deploy")]
}

/// The kept skills of [`present`].
fn kept() -> Vec<Skill> {
    present()
        .iter()
        .map(|name| skill(name, "Do it.", "1. Do it."))
        .collect()
}

fn skill(name: &str, description: &str, body: &str) -> Skill {
    Skill {
        name: name.to_owned(),
        description: description.to_owned(),
        body: body.to_owned(),
        author: None,
        category: None,
        path: std::path::PathBuf::new(),
    }
}

#[test]
fn an_ask_names_each_source_by_agent_and_name() {
    let sources = pair();
    assert_eq!(label(&sources[1]), "bo/fix-ci");
    assert_eq!(refusal("k", &sources, &present()), None);
}

#[test]
fn an_ask_is_refused_when_it_is_not_a_merge_across_agents() {
    let sources = pair();
    let refused = |key: &str, sources: &[OutsideSource]| {
        refusal(key, sources, &present()).unwrap_or_default()
    };
    assert!(refused("", &sources).contains("`key`"));
    assert!(refused("a\u{1f}1", &sources).contains("control character"));
    assert!(refused("k", &sources[..1]).contains("2 to 8"));
    let twice = vec![source("bo", "fix-ci", false), source("bo", "fix-ci", false)];
    assert!(refused("k", &twice).contains("one agent and name"));
    let mine = vec![source("ana", "fix-ci", true), source("ana", "deploy", true)];
    assert!(refused("k", &mine).contains("consolidation merges those"));
    let gone = vec![
        source("ana", "heal-ci", true),
        source("bo", "fix-ci", false),
    ];
    assert!(refused("k", &gone).contains("not a kept skill of this agent"));
    let slash = vec![source("a/b", "x", false), source("bo", "fix-ci", false)];
    assert!(refused("k", &slash).contains("no `/`"));
}

#[test]
fn each_source_passes_the_checks_of_a_skill_here() {
    let mut empty_record = pair();
    empty_record[1].record.trigger = String::new();
    assert!(
        refusal("k", &empty_record, &present())
            .unwrap_or_default()
            .contains("the record of `bo/fix-ci`")
    );
    let mut bad_case = pair();
    bad_case[1].cases = vec![EvalCase {
        task: String::from("t"),
        checks: Vec::new(),
        differs: None,
    }];
    assert!(
        refusal("k", &bad_case, &present())
            .unwrap_or_default()
            .contains("the cases of `bo/fix-ci`")
    );
    let mut merged = pair();
    merged[1].cases = vec![case("m"); crate::skill_merge::MAX_MERGE_CASES];
    assert_eq!(
        refusal("k", &merged, &present()),
        None,
        "a source that is a merge keeps its merge cases"
    );
    merged[1].cases.push(case("m"));
    assert!(
        refusal("k", &merged, &present())
            .unwrap_or_default()
            .contains("more than 15 cases")
    );
    let mut over = pair();
    over[1].kept_mean = Some(1001);
    assert!(
        refusal("k", &over, &present())
            .unwrap_or_default()
            .contains("over 1000")
    );
}

#[test]
fn the_digest_ignores_order_and_sees_each_text() {
    let sources = pair();
    let mut turned = sources.clone();
    turned.reverse();
    assert_eq!(digest(&sources), digest(&turned));
    let mut edited = sources.clone();
    edited[1].body.push_str(" Twice.");
    assert_ne!(digest(&sources), digest(&edited));
}

fn ask(id: i64, drafted: Option<&str>, failed: bool) -> Ask {
    let sources = pair();
    Ask {
        id,
        digest: digest(&sources),
        sources,
        drafted: drafted.map(str::to_owned),
        draft: drafted.map(|_| 1),
        failed,
    }
}

const BODY: &str = "# CI\n\n## Fix\n\nRead the log.";

fn merge_ask(id: i64) -> MergeAsk {
    MergeAsk {
        sources: vec![String::from("bo/fix-ci"), String::from("ana/fix-ci")],
        sections: vec![
            MergeSection {
                heading: String::from("CI"),
                from: vec![String::from("ana/fix-ci")],
            },
            MergeSection {
                heading: String::from("CI / Fix"),
                from: vec![String::from("ana/fix-ci"), String::from("bo/fix-ci")],
            },
        ],
        outside: Some(id),
    }
}

fn context(open: Ask) -> MergeContext {
    MergeContext {
        kept: present(),
        asks: vec![open],
        ..MergeContext::default()
    }
}

#[test]
fn a_merge_across_agents_takes_the_cases_and_means_of_the_ask() {
    let context = context(ask(7, None, false));
    let own = vec![case("own")];
    // The merge may take the name of the source of this agent.
    let (cases, merge) = plan(&merge_ask(7), 7, "fix-ci", BODY, &own, &context).unwrap();
    assert_eq!(
        cases,
        vec![case("ana case"), case("bo case"), case("own")],
        "the cases of each source come first, in label order"
    );
    assert_eq!(merge.case_sources, vec![Some(0), Some(1), None]);
    assert_eq!(merge.outside, Some(7));
    assert_eq!(merge.cluster, context.asks[0].digest);
    let names: Vec<&str> = merge.sources.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["ana/fix-ci", "bo/fix-ci"]);
    assert_eq!(merge.sources[1].kept_mean, Some(800));
    assert_eq!(merge.sources[1].agent.as_deref(), Some("bo"));
    assert_eq!(merge.sources[1].trigger, "fix-ci");
    assert_eq!(
        merge.local(),
        ["fix-ci"],
        "only the source here retires here"
    );
}

#[test]
fn a_merge_across_agents_is_refused_off_its_ask() {
    let refused = |ask: &MergeAsk, name: &str, context: &MergeContext| {
        plan(ask, 7, name, BODY, &[], context).unwrap_err()
    };
    let open = context(ask(7, None, false));
    assert!(refused(&merge_ask(7), "deploy", &open).contains("does not absorb"));
    let mut short = merge_ask(7);
    short.sources.pop();
    assert!(refused(&short, "ci", &open).contains("each source of merge 7"));
    let none = MergeContext {
        kept: present(),
        ..MergeContext::default()
    };
    assert!(refused(&merge_ask(7), "ci", &none).contains("no merge 7 is open"));
    let waits = context(ask(7, Some("ci-one"), false));
    assert!(refused(&merge_ask(7), "ci-two", &waits).contains("`ci-one` of this ask waits"));
    assert!(plan(&merge_ask(7), 7, "ci-one", BODY, &[], &waits).is_ok());
    let failed = context(ask(7, None, true));
    assert!(refused(&merge_ask(7), "ci", &failed).contains("the owner decides"));
    let mut busy = context(ask(7, None, false));
    busy.measuring = vec![String::from("fix-ci")];
    assert!(refused(&merge_ask(7), "ci", &busy).contains("run again now"));
}

fn draft_of(stores: &SqliteStores, id: i64, name: &str) -> i64 {
    let (_, merge) = plan(
        &merge_ask(id),
        id,
        name,
        BODY,
        &[],
        &MergeContext {
            kept: present(),
            asks: asks(stores).unwrap(),
            ..MergeContext::default()
        },
    )
    .unwrap();
    stores
        .add_shaped_skill_draft(
            "m",
            name,
            "Fix CI.",
            BODY,
            DraftEvals {
                null_hypothesis: "One skill.",
                evals: r#"[{"task":"Fix it.","checks":[{"contains":"green"}]}]"#,
            },
            DraftShape {
                merge_of: &serde_json::to_string(&merge).unwrap(),
                ..DraftShape::NONE
            },
            3,
        )
        .unwrap()
}

#[test]
fn an_ask_is_due_until_a_draft_answers_it_and_a_decline_closes_it() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let off = take(&stores, &kept(), false, "k", &pair()).unwrap();
    assert!(off.unwrap_err().contains("consolidation off"));
    let id = take(&stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    assert_eq!(
        take(&stores, &kept(), true, "k", &pair()).unwrap(),
        Ok(id),
        "a retry keeps one ask"
    );
    let listed = due(&asks(&stores).unwrap());
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["outside"], id);
    assert_eq!(listed[0]["sources"][1]["source"], "bo/fix-ci");
    let draft = draft_of(&stores, id, "ci");
    let open = asks(&stores).unwrap();
    assert_eq!(open[0].drafted.as_deref(), Some("ci"));
    assert_eq!(due(&open).len(), 0, "a waiting draft answers the ask");
    assert!(
        !decline(&stores, &open[0].digest).unwrap(),
        "a keep-apart does not close an ask that a draft answers"
    );
    let found = stores.skill_draft(draft).unwrap().unwrap();
    assert!(stores.close_skill_draft(draft, false).unwrap());
    crate::skill_merge::note_decline(&stores, &found).unwrap();
    assert_eq!(asks(&stores).unwrap(), [], "the decline closes the ask");
    let state = stores.outside_merge(id).unwrap().unwrap().state;
    assert_eq!(state, littleguy_stores::outside_merges::DECLINED);
}

/// Each open ask as the owner reads it, with the consolidation off, since
/// an ask must close then too.
fn owner_view(stores: &SqliteStores) -> Vec<crate::protocol::OpenMergeAsk> {
    let off = littleguy_core::config::SkillConsolidateConfig {
        on: false,
        ..littleguy_core::config::SkillConsolidateConfig::default()
    };
    crate::skill_merge::standing(stores, &[], off).unwrap().asks
}

/// Issue 545: the owner reads the digest of an open ask, and closes the
/// ask with it.
#[test]
fn the_owner_sees_each_open_ask_and_closes_it_by_its_digest() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = take(&stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    let open = owner_view(&stores);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, id);
    assert_eq!(open[0].sources, ["ana/fix-ci", "bo/fix-ci"]);
    assert_eq!(open[0].draft, None);
    let draft = draft_of(&stores, id, "ci");
    assert_eq!(owner_view(&stores)[0].draft, Some(draft));
    assert!(stores.close_skill_draft(draft, false).unwrap());
    assert!(decline(&stores, &open[0].digest).unwrap());
    assert_eq!(owner_view(&stores), []);
}

/// Issue 545: each ask carries the texts of its sources, so `list_plans`
/// lists the oldest few. A later one takes the place of a closed one.
#[test]
fn the_due_asks_are_bounded_and_none_is_lost() {
    let stores = SqliteStores::open_in_memory().unwrap();
    for n in 0..=super::MAX_DUE {
        let mut sources = pair();
        sources[1].description = format!("Fix CI, way {n}.");
        take(&stores, &kept(), true, &format!("k{n}"), &sources)
            .unwrap()
            .unwrap();
    }
    let open = asks(&stores).unwrap();
    assert_eq!(open.len(), super::MAX_DUE + 1);
    let numbers = |open: &[Ask]| -> Vec<i64> {
        due(open)
            .iter()
            .filter_map(|ask| ask["outside"].as_i64())
            .collect()
    };
    let ids: Vec<i64> = open.iter().map(|ask| ask.id).collect();
    assert_eq!(numbers(&open), ids[..super::MAX_DUE]);
    assert!(decline(&stores, &open[0].digest).unwrap());
    assert_eq!(numbers(&asks(&stores).unwrap()), ids[1..]);
}

#[test]
fn a_keep_apart_closes_an_ask_that_no_draft_answers() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = take(&stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    assert!(!decline(&stores, "other").unwrap());
    assert!(decline(&stores, &digest(&pair())).unwrap());
    let state = stores.outside_merge(id).unwrap().unwrap().state;
    assert_eq!(state, littleguy_stores::outside_merges::DECLINED);
}

#[test]
fn an_accept_retires_only_the_source_here_and_closes_the_ask() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for name in ["fix-ci", "deploy"] {
        crate::skills::write(dir.path(), name, "Do it.", "1. Do it.", "owner").unwrap();
    }
    let mut sources = pair();
    // The ask carries the text of the source here as it stands.
    sources[0].description = String::from("Do it.");
    sources[0].body = String::from("1. Do it.");
    let id = take(&stores, &kept(), true, "k", &sources)
        .unwrap()
        .unwrap();
    let draft = draft_of(&stores, id, "ci");
    let found = stores.skill_draft(draft).unwrap().unwrap();
    let merge = crate::skill_merge::of(&found).unwrap();
    crate::skills::write(dir.path(), "fix-ci", "Do it.", "1. Do it twice.", "owner").unwrap();
    assert!(
        crate::skill_merge::changed_since(&stores, dir.path(), &merge)
            .unwrap()
            .unwrap_or_default()
            .contains("changed since the merge was asked for"),
        "a revision of the source here after the ask stops the accept"
    );
    crate::skills::write(dir.path(), "fix-ci", "Do it.", "1. Do it.", "owner").unwrap();
    assert_eq!(
        crate::skill_merge::changed_since(&stores, dir.path(), &merge).unwrap(),
        None
    );
    crate::skill_merge::absorb(dir.path(), &stores, &merge, "ci").unwrap();
    let left: Vec<String> = crate::skills::load(dir.path())
        .unwrap()
        .skills
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    assert_eq!(left, ["deploy"]);
    let state = stores.outside_merge(id).unwrap().unwrap().state;
    assert_eq!(state, littleguy_stores::outside_merges::ACCEPTED);
    assert!(
        crate::skill_merge::changed_since(&stores, dir.path(), &merge)
            .unwrap()
            .unwrap_or_default()
            .contains("`fix-ci`"),
        "a source here that is gone stops the accept"
    );
}

#[test]
fn a_decline_of_a_merge_that_showed_no_gain_closes_its_ask() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = take(&stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    let draft = draft_of(&stores, id, "ci");
    let run = stores.next_eval_run().unwrap().unwrap();
    assert!(stores.start_eval_run(run.id, 5, 100).unwrap());
    let ending = littleguy_stores::skill_evals::Ending {
        state: "no_gain",
        with_mean: Some(10),
        without_mean: Some(900),
        note: Some("fell"),
    };
    assert!(stores.finish_eval_run(run.id, ending, 4).unwrap());
    let open = asks(&stores).unwrap();
    assert!(open[0].failed, "the gate closed the merge of the ask");
    let seen = owner_view(&stores);
    assert_eq!((seen[0].draft, seen[0].failed), (Some(draft), true));
    assert!(
        !stores.close_skill_draft(draft, false).unwrap(),
        "a plain decline takes only a draft that waits"
    );
    let (found, status) = stores.skill_draft_any(draft).unwrap().unwrap();
    assert_eq!(status, "no_gain");
    assert!(stores.decline_failed_merge(draft).unwrap());
    assert!(
        !stores.decline_failed_merge(draft).unwrap(),
        "it closes once"
    );
    crate::skill_merge::note_decline(&stores, &found).unwrap();
    assert_eq!(asks(&stores).unwrap(), [], "the decline closes the ask");
    let again = take(&stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    assert_ne!(again, id, "the owner may ask for the merge again");
}

/// Takes the ask `k` of [`pair`], and accepts its merge as `name`.
fn accepted(stores: &SqliteStores, name: &str) -> i64 {
    let id = take(stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    let draft = draft_of(stores, id, name);
    assert!(stores.accept_skill_draft(draft, 4).unwrap());
    let state = littleguy_stores::outside_merges::ACCEPTED;
    assert!(stores.close_outside_merge(id, state).unwrap());
    id
}

/// Issue 544: a retry after the accept opened the merge again.
#[test]
fn a_retry_after_the_accept_keeps_the_accepted_ask() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = accepted(&stores, "ci");
    // The accept retired `fix-ci`, the source here.
    for merged in [
        skill("ci", "Fix CI.", BODY),
        skill("ci", "Fix CI.", "Revised."),
    ] {
        let now = [merged, skill("deploy", "Do it.", "1. Do it.")];
        assert_eq!(take(&stores, &now, true, "k", &pair()).unwrap(), Ok(id));
        assert_eq!(
            take(&stores, &now, true, "k2", &pair()).unwrap(),
            Ok(id),
            "the same sources under a new key"
        );
    }
    assert_eq!(asks(&stores).unwrap(), []);
}

#[test]
fn a_retry_keeps_the_accepted_ask_of_a_merge_named_after_a_source() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = accepted(&stores, "fix-ci");
    let now = [skill("fix-ci", "Fix CI.", BODY)];
    assert_eq!(take(&stores, &now, true, "k", &pair()).unwrap(), Ok(id));
    assert_eq!(asks(&stores).unwrap(), []);
    // The owner writes the source back over the merged skill.
    let source = &pair()[0];
    let back = [skill("fix-ci", &source.description, &source.body)];
    let again = take(&stores, &back, true, "k", &pair()).unwrap().unwrap();
    assert_ne!(again, id, "the merge is undone");
    assert_eq!(asks(&stores).unwrap().len(), 1);
}

#[test]
fn the_owner_asks_again_after_the_merged_skill_is_gone() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let id = accepted(&stores, "ci");
    let refused = take(&stores, &[], true, "k", &pair()).unwrap();
    assert!(refused.unwrap_err().contains("not a kept skill"));
    let again = take(&stores, &kept(), true, "k", &pair()).unwrap().unwrap();
    assert_ne!(again, id);
}
