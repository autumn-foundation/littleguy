//! The counts of the workspace tabs, against the listings that they count.

use littleguy_core::{
    PatchesConfig, SandboxApprove, SandboxBackend as BackendKind, SandboxConfig, ScriptsConfig,
};
use littleguy_stores::patches::NewPatch;
use littleguy_stores::scripts::ScriptDraft;
use littleguy_stores::skill_drafts::DraftEvals;
use littleguy_stores::skill_evals::Ending;

use super::*;
use crate::patches::fake::{REPO, with_main};
use crate::scripts::testing::EchoBackend;

/// A config with each tab on.
fn every_tab(dir: &Path) -> Config {
    let mut config = config();
    config.refine = Some(littleguy_core::RefineConfig::default());
    config.skills.dir = Some(dir.join("skills"));
    config.patches = Some(PatchesConfig {
        integration: String::from("pr"),
        repo: String::from(REPO),
        base: String::from("main"),
    });
    config.sandbox = Some(SandboxConfig {
        backend: BackendKind::Process,
        network: false,
        approve: SandboxApprove::Always,
        files: littleguy_core::SandboxFiles::Shared,
        limits: littleguy_core::SandboxLimits::default(),
        env: littleguy_core::RunEnv::default(),
    });
    config.scripts = Some(ScriptsConfig {
        dir: Some(dir.join("scripts")),
        network: false,
    });
    config
}

/// A daemon on `config`, with a fake GitHub and a sandbox that runs
/// nothing when the config wants them.
fn open(dir: &Path, config: &Config) -> Daemon {
    let (github, _) = with_main();
    let scripts = config.scripts.as_ref().map(|scripts| {
        crate::sandbox::runtime_on(
            Arc::new(EchoBackend::default()),
            &scripts.sandbox(config.sandbox.as_ref().unwrap()),
        )
        .unwrap()
    });
    let extras = Extras {
        api: Some((
            Arc::new(github) as Arc<dyn littleguy_tools::api::ProviderApi>,
            Vec::new(),
        )),
        scripts,
        ..Extras::default()
    };
    Daemon::open_with(
        &dir.join("lg.db"),
        config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
}

/// What the tabs counted from the four listings.
async fn from_the_listings(daemon: &mut Daemon) -> Response {
    let goals = match daemon.handle_request(UID, Request::Plans).await {
        Response::Plans { goals, .. } => goals.iter().filter(|g| g.status == "proposed").count(),
        _ => 0,
    };
    let skills = match daemon.handle_request(UID, Request::Skills).await {
        Response::Skills { drafts, .. } => drafts
            .iter()
            .filter(|draft| {
                !draft
                    .evals
                    .as_ref()
                    .is_some_and(|run| matches!(run.state.as_str(), "queued" | "running"))
            })
            .count(),
        _ => 0,
    };
    let patches = match daemon.handle_request(UID, Request::Patches).await {
        Response::Patches { patches, .. } => {
            Some(patches.iter().filter(|p| p.status == "waiting").count())
        }
        _ => None,
    };
    let scripts = match daemon.handle_request(UID, Request::Scripts).await {
        Response::Scripts { drafts, .. } => Some(drafts.len()),
        _ => None,
    };
    let small = |n: usize| u32::try_from(n).unwrap();
    Response::TabCounts {
        goals: small(goals),
        skills: small(skills),
        patches: patches.map(small),
        scripts: scripts.map(small),
    }
}

/// Checks the counts against the listings, and returns them.
async fn checked(daemon: &mut Daemon, when: &str) -> (u32, u32, Option<u32>, Option<u32>) {
    let listed = from_the_listings(daemon).await;
    let counted = daemon.handle_request(UID, Request::TabCounts).await;
    assert_eq!(counted, listed, "{when}");
    let Response::TabCounts {
        goals,
        skills,
        patches,
        scripts,
    } = counted
    else {
        panic!("not the counts");
    };
    (goals, skills, patches, scripts)
}

/// Ends the open eval run as `state`.
fn end_run(stores: &littleguy_stores::SqliteStores, state: &str) {
    let run = stores.next_eval_run().unwrap().unwrap();
    assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
    let ending = Ending {
        state,
        with_mean: None,
        without_mean: None,
        note: None,
    };
    assert!(stores.finish_eval_run(run.id, ending, 1).unwrap());
}

fn patch(n: u32) -> NewPatch {
    NewPatch {
        title: format!("Patch {n}"),
        body: String::from("It needs it."),
        base: String::from("abc"),
        edits: String::from("[]"),
        diff: String::from("--- a\n+++ b\n"),
        digest: format!("d{n}"),
        revises: None,
        serves: None,
    }
}

fn script(name: &str) -> ScriptDraft {
    ScriptDraft {
        id: 0,
        name: name.to_owned(),
        runtime: String::from("sh"),
        description: String::from("Print."),
        code: String::from("echo hi\n"),
        created_ms: 0,
        usage: String::new(),
        purpose: String::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_counts_are_those_of_the_listings_in_each_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), &every_tab(dir.path()));
    assert_eq!(
        checked(&mut daemon, "empty").await,
        (0, 0, Some(0), Some(0))
    );
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());

    let goal = |n: u32| {
        stores
            .propose_goal(&format!("g{n}"), &format!("Goal {n}"), "w", None, None, 1)
            .unwrap()
    };
    let (kept, declined, _) = (goal(1), goal(2), goal(3));
    assert!(stores.accept_goal(kept, 2).unwrap());
    assert!(stores.decline_goal(declined).unwrap());
    for n in 0..3 {
        stores.add_patch(&format!("p{n}"), &patch(n), 1).unwrap();
        stores
            .add_script_draft(&format!("c{n}"), &script(&format!("print-{n}")), 1)
            .unwrap();
    }
    assert!(stores.decline_patch(1, None, 2).unwrap());
    assert!(stores.decline_script_draft(2).unwrap());
    // The mark of outside text and the council do not change a tab.
    #[cfg(feature = "council")]
    stores.mark_proposals(0, true).unwrap();
    assert_eq!(
        checked(&mut daemon, "goals, patches and scripts").await,
        (1, 0, Some(2), Some(2))
    );

    let draft = |n: u32| {
        stores
            .add_skill_draft(
                &format!("s{n}"),
                &format!("deploy-{n}"),
                "Ship the site.",
                "1. Build.",
                DraftEvals {
                    null_hypothesis: "I did it by hand.",
                    evals: r#"[{"task": "Do it.", "checks": [{"contains": "done"}]}]"#,
                },
                1,
            )
            .unwrap()
    };
    let first = draft(1);
    assert_eq!(checked(&mut daemon, "a queued run").await.1, 0);
    let run = stores.next_eval_run().unwrap().unwrap();
    assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
    assert_eq!(checked(&mut daemon, "a running run").await.1, 0);
    let ending = Ending {
        state: "gain",
        with_mean: Some(900),
        without_mean: Some(100),
        note: None,
    };
    assert!(stores.finish_eval_run(run.id, ending, 1).unwrap());
    assert_eq!(checked(&mut daemon, "a gain").await.1, 1);
    for (n, state) in [(2, "unmeasured"), (3, "off"), (4, "no_gain")] {
        draft(n);
        end_run(&stores, state);
        checked(&mut daemon, state).await;
    }
    // A new run of a draft measures it again, so it waits for nobody.
    let before = checked(&mut daemon, "before a new run").await.1;
    assert!(stores.rerun_draft_evals(first, "owner", 3).unwrap());
    let again = checked(&mut daemon, "a new run").await.1;
    assert_eq!(again, before - 1);
    assert!(stores.close_skill_draft(first, false).unwrap());
    checked(&mut daemon, "a declined draft").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tab_that_is_off_counts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.tools.plans = false;
    let mut daemon = open(dir.path(), &config);
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    stores
        .propose_goal("g1", "Goal", "w", None, None, 1)
        .unwrap();
    stores
        .add_skill_draft("s1", "deploy", "Ship.", "1. Build.", DraftEvals::NONE, 1)
        .unwrap();
    end_run(&stores, "gain");
    assert_eq!(checked(&mut daemon, "all off").await, (0, 0, None, None));
}

/// Only the owner reads the counts.
#[tokio::test(flavor = "multi_thread")]
async fn another_user_reads_no_counts() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), &config());
    assert!(matches!(
        daemon.handle_request(UID + 1, Request::TabCounts).await,
        Response::Error { .. }
    ));
}
