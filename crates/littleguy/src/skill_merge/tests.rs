use littleguy_core::config::SkillConsolidateConfig;
use littleguy_core::skill_gate::{CaseScores, Check, EvalCase};
use littleguy_core::skill_overlap::{Record, Step};

use super::{
    MAX_MERGE_CASES, MergeAsk, MergeContext, MergeOf, MergeSection, MergeSource, mark, plan,
    regression,
};
use crate::protocol::MergeState;
use crate::skill_consolidate::{Rival, consolidation};

fn record(trigger: &str, tools: &[&str]) -> Record {
    Record {
        trigger: trigger.to_owned(),
        steps: tools
            .iter()
            .map(|tool| Step {
                verb: format!("call {tool}"),
                tools: vec![(*tool).to_owned()],
            })
            .collect(),
        check: String::from("it is green"),
        boundary: String::from("not for flakes"),
    }
}

fn rival(name: &str, kept: bool) -> Rival {
    Rival {
        name: name.to_owned(),
        kept,
        record: record(name, &["ci_logs", "edit_file", "run_tests"]),
        trace: Vec::new(),
    }
}

fn config() -> SkillConsolidateConfig {
    SkillConsolidateConfig::default()
}

fn case(task: &str) -> EvalCase {
    EvalCase {
        task: task.to_owned(),
        checks: vec![Check::Contains(String::from("green"))],
        differs: None,
    }
}

/// Three kept skills that do the same thing, and their marked clusters.
fn three() -> (Vec<Rival>, crate::protocol::SkillConsolidation) {
    let rivals = vec![
        rival("fix-ci", true),
        rival("heal-ci", true),
        rival("mend-ci", true),
    ];
    let kept: Vec<(String, Option<String>)> = rivals
        .iter()
        .map(|rival| (rival.name.clone(), None))
        .collect();
    let found = consolidation(&rivals, &kept, config());
    (rivals, found)
}

const BODY: &str = "# CI\n\n## Fix\n\nRead the log.\n\n## Check\n\nRun the tests.";

fn ask() -> MergeAsk {
    MergeAsk {
        sources: vec![
            String::from("heal-ci"),
            String::from("fix-ci"),
            String::from("mend-ci"),
        ],
        sections: vec![
            MergeSection {
                heading: String::from("CI"),
                from: vec![String::from("fix-ci")],
            },
            MergeSection {
                heading: String::from("CI / Fix"),
                from: vec![String::from("fix-ci"), String::from("heal-ci")],
            },
            MergeSection {
                heading: String::from("CI / Check"),
                from: vec![String::from("mend-ci")],
            },
        ],
        outside: None,
    }
}

fn context(found: crate::protocol::SkillConsolidation) -> MergeContext {
    MergeContext {
        consolidation: found,
        kept: vec![
            String::from("fix-ci"),
            String::from("heal-ci"),
            String::from("mend-ci"),
            String::from("deploy"),
        ],
        kept_cases: vec![
            (
                String::from("fix-ci"),
                vec![case("f1"), case("f2"), case("f3")],
            ),
            (String::from("heal-ci"), vec![case("h1")]),
        ],
        kept_means: vec![(String::from("fix-ci"), 800)],
        waiting: Vec::new(),
        measuring: Vec::new(),
        asks: Vec::new(),
    }
}

#[test]
fn a_cluster_of_enough_kept_skills_is_due_and_a_decline_or_a_draft_marks_it() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    assert_eq!(found.clusters.len(), 1);
    let digest = found.clusters[0].digest.clone();
    assert_eq!(digest.len(), 64);
    assert_eq!(found.clusters[0].merge, MergeState::Due);
    let (_, mut declined) = three();
    mark(&mut declined, &rivals, &[digest], &[]);
    assert_eq!(declined.clusters[0].merge, MergeState::Declined);
    let (_, mut waiting) = three();
    let sources = vec![
        String::from("mend-ci"),
        String::from("fix-ci"),
        String::from("heal-ci"),
    ];
    mark(&mut waiting, &rivals, &[], &[sources]);
    assert_eq!(waiting.clusters[0].merge, MergeState::Waiting);
}

#[test]
fn a_draft_in_a_cluster_does_not_count_toward_a_merge() {
    let rivals = vec![
        rival("fix-ci", true),
        rival("heal-ci", true),
        rival("mend-ci", false),
    ];
    let kept = vec![
        (String::from("fix-ci"), None),
        (String::from("heal-ci"), None),
    ];
    let mut found = consolidation(&rivals, &kept, config());
    mark(&mut found, &rivals, &[], &[]);
    assert!(found.clusters[0].mergeable);
    assert_eq!(found.clusters[0].merge, MergeState::Short);
}

#[test]
fn a_changed_record_changes_the_digest() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    let mut changed = rivals.clone();
    changed[0].record.boundary = String::from("not on main");
    let (_, mut again) = three();
    mark(&mut again, &changed, &[], &[]);
    assert_ne!(found.clusters[0].digest, again.clusters[0].digest);
}

#[test]
fn a_merge_takes_the_kept_cases_of_its_sources_then_its_own() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    let (cases, merge) = plan(&ask(), "ci-repair", BODY, &[case("own")], &context(found)).unwrap();
    let tasks: Vec<&str> = cases.iter().map(|case| case.task.as_str()).collect();
    assert_eq!(tasks, ["f1", "h1", "f2", "f3", "own"]);
    assert_eq!(
        merge.case_sources,
        [Some(0), Some(1), Some(0), Some(0), None]
    );
    let names: Vec<&str> = merge.sources.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["fix-ci", "heal-ci", "mend-ci"]);
    assert_eq!(merge.sources[0].kept_mean, Some(800));
    assert_eq!(merge.sources[1].kept_mean, None);
    assert_eq!(merge.cluster.len(), 64);
}

#[test]
fn the_cases_of_a_merge_stop_at_the_cap_with_a_share_for_each_source() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    let mut context = context(found);
    context.kept_cases = vec![
        (
            String::from("fix-ci"),
            (0..12).map(|n| case(&format!("f{n}"))).collect(),
        ),
        (
            String::from("heal-ci"),
            (0..12).map(|n| case(&format!("h{n}"))).collect(),
        ),
    ];
    let own: Vec<EvalCase> = (0..5).map(|n| case(&format!("o{n}"))).collect();
    let (cases, merge) = plan(&ask(), "ci-repair", BODY, &own, &context).unwrap();
    assert_eq!(cases.len(), MAX_MERGE_CASES);
    let from = |at: usize| {
        merge
            .case_sources
            .iter()
            .filter(|s| **s == Some(at))
            .count()
    };
    assert_eq!((from(0), from(1)), (5, 5));
    assert_eq!(merge.case_sources.iter().filter(|s| s.is_none()).count(), 5);
}

#[test]
fn each_source_keeps_its_first_case_before_the_own_cases() {
    let sources: Vec<String> = (0..11).map(|n| format!("s{n}")).collect();
    let context = MergeContext {
        kept_cases: sources
            .iter()
            .map(|name| (name.clone(), vec![case(name)]))
            .collect(),
        ..MergeContext::default()
    };
    let own: Vec<EvalCase> = (0..5).map(|n| case(&format!("o{n}"))).collect();
    let mut own = own;
    own[4].differs = Some(String::from("It asks for one line."));
    let (cases, from) = super::cases_of(&super::kept_cases_of(&sources, &context), &own);
    assert_eq!(cases.len(), MAX_MERGE_CASES);
    assert_eq!(
        cases[11], own[4],
        "the do-no-harm case comes before the other own cases"
    );
    for at in 0..sources.len() {
        assert!(from.contains(&Some(at)), "source {at} has no case");
    }
    assert_eq!(from.iter().filter(|s| s.is_none()).count(), 4);
}

/// The sources fill the cap, so no case of the assistant runs. A merge that
/// loses its only do-no-harm case is refused rather than left unchecked.
#[test]
fn a_merge_that_would_lose_its_do_no_harm_case_is_refused() {
    let sources: Vec<EvalCase> = (0..MAX_MERGE_CASES)
        .map(|n| case(&format!("s{n}")))
        .collect();
    let mut harm = case("o");
    harm.differs = Some(String::from("It asks for one line."));
    let kept: Vec<&[EvalCase]> = sources.iter().map(std::slice::from_ref).collect();
    let own = [harm.clone()];
    let (full, _) = super::cases_of(&kept, &own);
    let refused = super::keeps_harm_case(&own, &full).unwrap_err();
    assert!(refused.contains("no room"), "{refused}");
    let (room, _) = super::cases_of(&kept[1..], &own);
    assert_eq!(super::keeps_harm_case(&own, &room), Ok(()));
    // The do-no-harm case of a source counts too.
    let mut with_source = full;
    with_source[0] = harm;
    assert_eq!(super::keeps_harm_case(&own, &with_source), Ok(()));
}

#[test]
fn a_merge_must_name_every_kept_skill_of_one_cluster() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    let mut short = ask();
    short.sources.pop();
    short.sections.pop();
    let error = plan(&short, "ci-repair", BODY, &[], &context(found)).unwrap_err();
    assert!(error.contains("every kept skill of one cluster"), "{error}");
}

#[test]
fn a_merge_is_refused_when_declined_waiting_off_or_named_after_another_skill() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    let digest = found.clusters[0].digest.clone();
    let named = plan(&ask(), "deploy", BODY, &[], &context(found)).unwrap_err();
    assert!(named.contains("does not absorb"), "{named}");

    let (_, mut declined) = three();
    mark(&mut declined, &rivals, &[digest], &[]);
    let error = plan(&ask(), "ci-repair", BODY, &[], &context(declined)).unwrap_err();
    assert!(error.contains("keeps these skills apart"), "{error}");

    let sources = ask().sources;
    let (_, mut waiting) = three();
    mark(&mut waiting, &rivals, &[], std::slice::from_ref(&sources));
    let mut waits = context(waiting);
    waits.waiting = vec![(String::from("ci-repair"), sources)];
    let error = plan(&ask(), "other-name", BODY, &[], &waits).unwrap_err();
    assert!(error.contains("waits"), "{error}");
    assert!(plan(&ask(), "ci-repair", BODY, &[], &waits).is_ok());

    let mut busy = context({
        let (_, mut found) = three();
        mark(&mut found, &rivals, &[], &[]);
        found
    });
    busy.measuring = vec![String::from("heal-ci")];
    let error = plan(&ask(), "ci-repair", BODY, &[], &busy).unwrap_err();
    assert!(error.contains("`heal-ci` run again"), "{error}");

    let (_, mut off) = three();
    off.on = false;
    mark(&mut off, &rivals, &[], &[]);
    let error = plan(&ask(), "ci-repair", BODY, &[], &context(off)).unwrap_err();
    assert!(error.contains("off"), "{error}");
}

#[test]
fn each_heading_names_its_sources_and_each_source_is_kept() {
    let (rivals, mut found) = three();
    mark(&mut found, &rivals, &[], &[]);
    let context = context(found);
    let mut missing_heading = ask();
    missing_heading.sections.remove(2);
    let error = plan(&missing_heading, "x", BODY, &[], &context).unwrap_err();
    assert!(error.contains("CI / Check"), "{error}");

    let mut stranger = ask();
    stranger.sections[0].from = vec![String::from("deploy")];
    let error = plan(&stranger, "x", BODY, &[], &context).unwrap_err();
    assert!(error.contains("not a source"), "{error}");

    let mut dropped = ask();
    dropped.sections[2].from = vec![String::from("fix-ci")];
    let error = plan(&dropped, "x", BODY, &[], &context).unwrap_err();
    assert!(error.contains("mend-ci"), "{error}");

    let error = plan(&ask(), "x", "Only prose.", &[], &context).unwrap_err();
    assert!(error.contains("needs headings"), "{error}");

    let mut unknown = ask();
    unknown.sections.push(MergeSection {
        heading: String::from("Elsewhere"),
        from: vec![String::from("fix-ci")],
    });
    let error = plan(&unknown, "x", BODY, &[], &context).unwrap_err();
    assert!(error.contains("no heading `Elsewhere`"), "{error}");
}

fn merge_of() -> MergeOf {
    MergeOf {
        cluster: String::from("d"),
        sources: vec![
            MergeSource {
                name: String::from("fix-ci"),
                kept_mean: Some(800),
                ..MergeSource::default()
            },
            MergeSource {
                name: String::from("heal-ci"),
                kept_mean: None,
                ..MergeSource::default()
            },
        ],
        case_sources: vec![Some(0), Some(1), None],
        sections: Vec::new(),
        outside: None,
    }
}

fn scores(with: &[&[u32]]) -> Vec<CaseScores> {
    with.iter()
        .map(|with| CaseScores {
            with: with.to_vec(),
            without: vec![0; with.len()],
        })
        .collect()
}

#[test]
fn a_trial_below_a_source_mean_minus_the_margin_is_a_regression() {
    // The margin is 100: 700 holds against the kept mean 800, 699 falls.
    let holds = scores(&[&[700, 900], &[0, 0], &[0, 0]]);
    assert_eq!(regression(&holds, &merge_of(), 100), None);
    let falls = scores(&[&[699, 900], &[1000, 1000], &[1000, 1000]]);
    let note = regression(&falls, &merge_of(), 100).unwrap();
    assert!(note.contains("`fix-ci`") && note.contains("800"), "{note}");
}

#[test]
fn a_source_with_no_kept_mean_and_the_own_cases_have_no_floor() {
    let low = scores(&[&[1000], &[0], &[0]]);
    assert_eq!(regression(&low, &merge_of(), 0), None);
}

#[test]
fn a_merge_that_found_no_gain_keeps_its_evidence_while_its_sources_stand() {
    use littleguy_stores::skill_drafts::{DraftEvals, DraftShape};
    let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
    let names = ["fix-ci", "heal-ci", "mend-ci"];
    for (n, name) in names.iter().enumerate() {
        let record =
            serde_json::to_string(&record(name, &["ci_logs", "edit_file", "run_tests"])).unwrap();
        let id = stores
            .add_shaped_skill_draft(
                &format!("k{n}"),
                name,
                "Fix CI.",
                "1. Fix.",
                DraftEvals::NONE,
                DraftShape {
                    record: &record,
                    ..DraftShape::NONE
                },
                1,
            )
            .unwrap();
        assert!(stores.accept_skill_draft(id, 2).unwrap());
    }
    let kept: Vec<crate::skills::Skill> = names
        .iter()
        .map(|name| crate::skills::Skill {
            name: (*name).to_owned(),
            description: String::from("Fix CI."),
            body: String::from("1. Fix."),
            author: None,
            category: None,
            path: std::path::PathBuf::new(),
        })
        .collect();
    let digest = super::standing(&stores, &kept, config()).unwrap().clusters[0]
        .digest
        .clone();
    let merge = serde_json::to_string(&MergeOf {
        cluster: digest,
        sources: names
            .iter()
            .map(|name| MergeSource {
                name: (*name).to_owned(),
                kept_mean: None,
                ..MergeSource::default()
            })
            .collect(),
        case_sources: vec![None],
        sections: Vec::new(),
        outside: None,
    })
    .unwrap();
    let draft = stores
        .add_shaped_skill_draft(
            "m",
            "ci-repair",
            "Fix CI.",
            "## Fix\n\n1. Fix.",
            DraftEvals {
                null_hypothesis: "One skill.",
                evals: r#"[{"task":"Fix it.","checks":[{"contains":"done"}]}]"#,
            },
            DraftShape {
                merge_of: &merge,
                ..DraftShape::NONE
            },
            3,
        )
        .unwrap();
    let run = stores.next_eval_run().unwrap().unwrap();
    assert!(stores.start_eval_run(run.id, 5, 100).unwrap());
    let ending = littleguy_stores::skill_evals::Ending {
        state: "no_gain",
        with_mean: Some(10),
        without_mean: Some(900),
        note: Some("fell"),
    };
    assert!(stores.finish_eval_run(run.id, ending, 4).unwrap());
    let found = super::standing(&stores, &kept, config()).unwrap();
    assert_eq!(found.merges.len(), 1, "the failed merge stays in view");
    assert_eq!(found.merges[0].draft, draft);
    assert_eq!(found.merges[0].evals, "no_gain");
    assert_eq!(
        found.clusters[0].merge,
        MergeState::Due,
        "a new merge may come"
    );
    // Once a source is gone, the old evidence no longer applies.
    let fewer = &kept[..2];
    assert_eq!(
        super::standing(&stores, fewer, config()).unwrap().merges,
        []
    );
}

#[cfg(feature = "session-cases")]
#[test]
fn a_merge_that_takes_the_name_of_a_source_keeps_every_session_case() {
    use littleguy_stores::session_cases::{CaseOf, NewSessionCase};
    let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for name in ["fix-ci", "heal-ci"] {
        crate::skills::write(dir.path(), name, "Fix CI.", "1. Fix.", "mark").unwrap();
        let case = NewSessionCase {
            message: littleguy_core::MessageId::new(format!("lg-{name}")).unwrap(),
            next: littleguy_core::MessageId::new("lg-next").unwrap(),
            kind: littleguy_core::session_case::Kind::Accepted,
            task: String::from("Fix the build."),
            checks: vec![littleguy_core::skill_gate::Check::Contains(name.to_owned())],
            quote: None,
        };
        let joined = stores.join_session_case(CaseOf::Skill(name), &case, 1);
        assert!(joined.unwrap().is_some());
    }
    let merge = MergeOf {
        sources: ["fix-ci", "heal-ci"]
            .map(|name| MergeSource {
                name: name.to_owned(),
                ..MergeSource::default()
            })
            .into(),
        cluster: String::from("digest"),
        case_sources: Vec::new(),
        sections: Vec::new(),
        outside: None,
    };
    super::absorb(dir.path(), &stores, &merge, "heal-ci").unwrap();
    let cases = stores.session_cases(CaseOf::Skill("heal-ci")).unwrap();
    assert_eq!(cases.len(), 2);
    assert_eq!(
        stores.session_cases(CaseOf::Skill("fix-ci")).unwrap(),
        Vec::new()
    );
}
