//! The config copy of the skill evals across a reload (ADR
//! `a-skill-proves-its-gain`), and the owner requests of the evals of a
//! lesson (ADR `lessons-prove-their-gain`).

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

/// ADR `lessons-prove-their-gain`: zerg queues, reads and cancels the evals
/// of a lesson draft through owner requests.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_queues_reads_and_cancels_the_evals_of_a_lesson() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
    let arm = |value: &str| {
        std::collections::BTreeMap::from([(String::from("zerg.dev/arm"), value.to_owned())])
    };
    let run = |with: &str| Request::RunLessonEvals {
        lesson: String::from("register-first"),
        null_hypothesis: String::from("I placed parts before the library."),
        evals: vec![littleguy_core::skill_gate::EvalCase {
            task: String::from("Place a part."),
            checks: vec![littleguy_core::skill_gate::Check::Contains(String::from(
                "placed",
            ))],
            differs: None,
        }],
        with_meta: arm(with),
        without_meta: arm("o.sig"),
        reason: String::from("draft 3"),
    };
    let states = |answer: Response| match answer {
        Response::LessonEvals { runs } => runs
            .into_iter()
            .map(|run| {
                assert_eq!(run.subject, "lesson");
                assert_eq!(run.name, "lesson:register-first");
                assert_eq!(run.draft, None);
                (run.state, run.evals.len())
            })
            .collect::<Vec<_>>(),
        // Print no whole answer: a response type can carry OAuth data.
        _ => panic!("the answer is not lesson evals"),
    };
    let queued = || (String::from("queued"), 1);
    let superseded = || (String::from("superseded"), 1);
    assert_eq!(
        states(daemon.handle_request(UID, run("w.sig")).await),
        [queued()]
    );
    assert_eq!(
        states(daemon.handle_request(UID, run("w.sig2")).await),
        [queued(), superseded()],
        "a new run supersedes the open one"
    );
    let read = Request::LessonEvals {
        lesson: String::from("register-first"),
    };
    assert_eq!(
        states(daemon.handle_request(UID, read.clone()).await),
        [queued(), superseded()]
    );
    let cancel = Request::CancelLessonEvals {
        lesson: String::from("register-first"),
    };
    assert_eq!(
        states(daemon.handle_request(UID, cancel).await),
        [superseded(), superseded()]
    );
    let unknown = Request::CancelLessonEvals {
        lesson: String::from("nobody"),
    };
    assert!(matches!(
        daemon.handle_request(UID, unknown).await,
        Response::LessonEvals { runs } if runs.is_empty()
    ));
    // A bad request queues nothing.
    let mut same = run("o.sig");
    if let Request::RunLessonEvals { lesson, .. } = &mut same {
        *lesson = String::from("other");
    }
    assert!(matches!(
        daemon.handle_request(UID, same).await,
        Response::Error { message } if message.contains("the same")
    ));
    assert!(matches!(
        daemon
            .handle_request(
                UID,
                Request::LessonEvals {
                    lesson: String::from("Bad Key")
                }
            )
            .await,
        Response::Error { .. }
    ));
    // Only the owner may.
    assert!(matches!(
        daemon.handle_request(UID + 1, read).await,
        Response::Error { message } if message.contains("only the owner")
    ));
}
