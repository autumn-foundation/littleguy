//! The config copy of the skill evals across a reload (ADR
//! `a-skill-proves-its-gain`).

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_writes_the_text_it_accepted_into_the_config_copy() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    let started = "owner = \"mark\"\n[model]\nname = \"a\"\n";
    std::fs::write(&file, started).unwrap();
    let config = Config::load(&file).unwrap();
    let copy = dir.path().join("evals-config.toml");
    std::fs::write(&copy, started).unwrap();
    let link = crate::skill_evals::Link::new(
        crate::skill_evals::Launch {
            exe: std::path::PathBuf::from("lg"),
            args: Vec::new(),
            db: dir.path().join("lg.db"),
            config: Some(copy.clone()),
        },
        Arc::new(|_: &littleguy_core::ModelConfig| String::from("m")),
    )
    .with_config_copy(Some(crate::skill_evals::ConfigCopy {
        to: copy.clone(),
        started: String::from(started),
    }));
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(OfflineModel::new()),
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None)
    .with_skill_evals(link);

    std::fs::write(
        &file,
        "owner = \"mark\"\nsystem = \"new\"\n[model]\nname = \"b\"\n",
    )
    .unwrap();
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    let running = std::fs::read_to_string(&copy).unwrap();
    assert!(
        running.contains("\"new\"") && running.contains("\"a\"") && !running.contains("\"b\""),
        "the live system and the model of the start: {running}"
    );

    // A later edit that no reload accepted never reaches the copy, and a
    // reload that fails keeps the text of the last one.
    std::fs::write(&file, "owner = \"mark\"\nsystem = \"later\"\nbrief = [").unwrap();
    let failed = daemon.handle_request(UID, Request::Reload).await;
    assert!(
        matches!(failed, Response::Error { .. }),
        "the reload went through"
    );
    daemon.send_eval_settings();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), running);
}
