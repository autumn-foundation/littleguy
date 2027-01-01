//! The rules of a repository end to end on the daemon (ADR
//! `a-repository-brings-its-rules`): the config turns the project tools
//! on, a sync brings the rules, and the mask decides when they come again.

use super::*;
use crate::guard::HOUSE_RULES_KEY;

const SYNC: &str = r#"use project_sync {"project": "app"}"#;

/// Whether each of two messages that sync `app` gets the rules, with old
/// results over `mask` characters hidden.
async fn two_syncs(mask: u32) -> [bool; 2] {
    let dir = tempfile::tempdir().unwrap();
    // Longer than the mask of 1000 characters.
    let rules = format!("Never push to main. {}", "Be kind. ".repeat(200));
    let rig = crate::projects::tests::rig_with(
        false,
        &[("AGENTS.md", &rules)],
        |config| config,
        |projects| projects,
    );
    let mut config = config();
    config.mask_tool_results_over = Some(mask);
    config.projects = Some(littleguy_core::ProjectsConfig {
        dir: Some(rig.dir.clone()),
        ..rig.projects.config.clone()
    });
    config.san_mateo = Config::parse(
        "owner = \"mark\"\n[san_mateo]\n\
         remote = { url = \"https://zerg.example/sm\", bearer_env = \"ZERG_MCP_TOKEN\" }",
    )
    .unwrap()
    .san_mateo;
    let token =
        |name: &str| (name == "ZERG_MCP_TOKEN").then(|| String::from("zmcp.mark.0123456789abcdef"));
    let extras = Extras {
        api: Some((
            Arc::clone(&rig.api) as Arc<dyn littleguy_tools::api::ProviderApi>,
            Vec::new(),
        )),
        keys: Arc::new(crate::house_keys::HouseKeys::env_only(Arc::new(token))),
        ..Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap();
    let mut got = [false; 2];
    for (at, id) in ["s-1", "s-2"].into_iter().enumerate() {
        let answer = daemon.handle_request(UID, request(id, SYNC)).await;
        let text = reply_text(&answer);
        assert!(text.contains("moved_to"), "message {id} did not sync");
        got[at] = text.contains(HOUSE_RULES_KEY) && text.contains("Never push to main.");
    }
    got
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rules_come_again_when_the_mask_hid_them() {
    assert_eq!(Box::pin(two_syncs(1000)).await, [true, true]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rules_come_once_while_the_model_sees_them() {
    // 0 turns the mask off.
    assert_eq!(Box::pin(two_syncs(0)).await, [true, false]);
}
