//! Task skills on the daemon (ADR `a-metaskill-writes-the-skill`).
//!
//! With `[skills] mode = "metaskill"`, a gate that says a message is a
//! task with steps writes a task skill into the message, under the gate
//! line. With no such gate, the assistant has `write_task_skill`. Each
//! task skill gets the outcome of its op.

#[cfg(feature = "gate")]
use autumn_harvest_agent::model::BoxFuture;
#[cfg(feature = "gate")]
use littleguy_core::gate::{Answers, Ask, Gate, Kind, Question, SURE};
#[cfg(feature = "gate")]
use littleguy_stores::task_skills::FROM_GATE;
use littleguy_stores::task_skills::FROM_TOOL;

use super::*;
use crate::skill_vet::tests::Scripted;

/// The text that the writer answers.
const WRITTEN: &str = "1. Sort the inbox.\n2. Check the order.";

/// A gate that asks coarse questions. It says yes to the procedure need
/// when `procedure`, and to each piece named in `fits`.
#[cfg(feature = "gate")]
#[derive(Debug)]
struct Coarse {
    procedure: bool,
    fits: Vec<&'static str>,
}

#[cfg(feature = "gate")]
impl Gate for Coarse {
    fn name(&self) -> &'static str {
        "coarse"
    }

    fn ask<'a>(
        &'a self,
        _state: &'a str,
        asks: &'a [Ask],
        questions: &'a [Question],
    ) -> BoxFuture<'a, Result<Answers, autumn_harvest_agent::AgentError>> {
        let yes = |hit: bool| if hit { SURE } else { 0 };
        let scores = asks
            .iter()
            .map(|ask| match ask {
                Ask::Need(Kind::Procedure) => yes(self.procedure),
                Ask::Need(_) | Ask::Group(..) => SURE,
                Ask::Piece(at) => yes(questions
                    .get(*at)
                    .is_some_and(|piece| self.fits.contains(&piece.name.as_str()))),
            })
            .collect();
        Box::pin(async move {
            Ok(Answers {
                scores,
                model: String::from("coarse-1"),
            })
        })
    }
}

/// A config with the metaskill mode, `[refine]` for skills, and a gate.
fn metaskill_config(gate: bool) -> Config {
    let mut config = config();
    config.refine = Some(littleguy_core::RefineConfig::default());
    config.memory.enabled = true;
    config.skills.mode = littleguy_core::config::SkillMode::Metaskill;
    if gate {
        config.gate = Config::parse("owner = \"mark\"\n[gate]\nbackend = \"words\"")
            .unwrap()
            .gate;
    }
    config
}

/// A daemon of `config` whose task skills `writer` writes, over a fresh
/// skills folder.
async fn open_writer(dir: &Path, config: &Config, writer: &Arc<Scripted>) -> Daemon {
    open_with_writer(dir, config, writer, false).await
}

/// A daemon as [`open_writer`] makes, that gives each op a task skill when
/// `always`, as an eval trial of the metaskill does.
async fn open_with_writer(
    dir: &Path,
    config: &Config,
    writer: &Arc<Scripted>,
    always: bool,
) -> Daemon {
    let extras = Extras {
        writer: Some(Arc::clone(writer) as Arc<dyn AgentModel>),
        task_always: always,
        ..Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &dir.join("lg.db"),
        config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
    .with_skills_dir(dir.join("skills"));
    std::fs::create_dir_all(dir.join("skills")).unwrap();
    daemon.tick().await.unwrap();
    daemon
}

/// The first user message of the transcript of `state`.
fn first_message(state: &autumn_harvest_agent::AgentState) -> String {
    state
        .transcript
        .iter()
        .find_map(|message| match message.content.first() {
            Some(autumn_harvest_agent::ContentPart::Text(text))
                if message.role == autumn_harvest_agent::ChatRole::User =>
            {
                Some(text.clone())
            }
            _ => None,
        })
        .unwrap()
}

#[cfg(feature = "gate")]
#[tokio::test(flavor = "multi_thread")]
async fn a_task_gets_a_written_skill_under_the_gate_line() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut daemon = open_writer(dir.path(), &metaskill_config(true), &writer).await;
    daemon.kit.gate = Some(Arc::new(Coarse {
        procedure: true,
        fits: Vec::new(),
    }));
    let reply = daemon
        .handle_request(UID, request("t-1", "sort my inbox"))
        .await;
    assert_eq!(reply_text(&reply), "ok: sort my inbox");
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let sent = first_message(&state);
    let block = littleguy_core::task_skill::block(WRITTEN).unwrap();
    assert!(sent.contains(&format!("{block}\nsort my inbox")), "{sent}");
    assert_eq!(crate::clock::unstamped(&sent), "sort my inbox");
    // The writer read the metaskill and the task, never the transcript.
    let seen = writer.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].contains("# Task\n\nsort my inbox"), "{}", seen[0]);
    assert!(seen[0].contains("## Read the task"));
    let rows = daemon.kit.stores.as_ref().unwrap().task_skills(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, FROM_GATE);
    assert_eq!(rows[0].outcome.as_deref(), Some("answered"));

    // A message that is no task writes nothing.
    daemon.kit.gate = Some(Arc::new(Coarse {
        procedure: false,
        fits: Vec::new(),
    }));
    daemon.handle_request(UID, request("t-2", "hello")).await;
    assert_eq!(writer.seen.lock().unwrap().len(), 1);
}

#[cfg(feature = "gate")]
#[tokio::test(flavor = "multi_thread")]
async fn a_routed_kept_skill_wins_over_a_task_skill() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut daemon = open_writer(dir.path(), &metaskill_config(true), &writer).await;
    crate::skills::write(
        &dir.path().join("skills"),
        "triage-inbox",
        "Sort the inbox.",
        "\"Oldest first.\"",
        "mark",
    )
    .unwrap();
    daemon.kit.gate = Some(Arc::new(Coarse {
        procedure: true,
        fits: vec!["triage-inbox"],
    }));
    daemon
        .handle_request(UID, request("k-1", "sort my inbox"))
        .await;
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let sent = first_message(&state);
    assert!(sent.contains("`triage-inbox`"), "{sent}");
    assert!(!sent.contains(littleguy_core::task_skill::TASK_SKILL_MARK));
    assert_eq!(writer.seen.lock().unwrap().len(), 0);
}

#[cfg(feature = "gate")]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_writer_sends_the_message_without_a_block() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| None));
    let mut daemon = open_writer(dir.path(), &metaskill_config(true), &writer).await;
    daemon.kit.gate = Some(Arc::new(Coarse {
        procedure: true,
        fits: Vec::new(),
    }));
    let reply = daemon
        .handle_request(UID, request("f-1", "sort my inbox"))
        .await;
    assert_eq!(reply_text(&reply), "ok: sort my inbox");
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let sent = first_message(&state);
    assert!(!sent.contains(littleguy_core::task_skill::TASK_SKILL_MARK));
    let rows = daemon.kit.stores.as_ref().unwrap().task_skills(5).unwrap();
    assert_eq!(rows, Vec::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_gate_the_assistant_writes_its_own_task_skill() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut daemon = open_writer(dir.path(), &metaskill_config(false), &writer).await;
    let reply = daemon
        .handle_request(
            UID,
            request(
                "w-1",
                "use write_task_skill {\"task\": \"Sort the inbox by date.\"}",
            ),
        )
        .await;
    let answer = reply_text(&reply);
    assert!(answer.contains("Sort the inbox."));
    let seen = writer.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    // The writer lists the tools of the run, not itself.
    assert!(!seen[0].contains("- write_task_skill:"), "{}", seen[0]);
    let rows = daemon.kit.stores.as_ref().unwrap().task_skills(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, FROM_TOOL);
    assert_eq!(rows[0].outcome.as_deref(), Some("answered"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_shelf_mode_writes_no_task_skill() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut shelf = metaskill_config(false);
    shelf.skills.mode = littleguy_core::config::SkillMode::Shelf;
    let mut daemon = open_writer(dir.path(), &shelf, &writer).await;
    assert!(daemon.kit.task_writer.is_none());
    let reply = daemon
        .handle_request(
            UID,
            request("s-1", "use write_task_skill {\"task\": \"Sort.\"}"),
        )
        .await;
    let answer = reply_text(&reply);
    assert!(!answer.contains("Sort the inbox."));
    assert_eq!(writer.seen.lock().unwrap().len(), 0);
}

/// A trial of the metaskill writes a task skill for each op, with no gate,
/// and offers no tool that writes or edits one.
#[tokio::test(flavor = "multi_thread")]
async fn a_trial_writes_a_task_skill_for_each_op() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut daemon = open_with_writer(dir.path(), &metaskill_config(false), &writer, true).await;
    let edit = "use propose_metaskill_edit {\"section\": \"Repair once\", \"text\": \"Retry.\", \"null_hypothesis\": \"None.\", \"evals\": [{\"task\": \"t\", \"checks\": [{\"contains\": \"x\"}]}]}";
    daemon.handle_request(UID, request("a-1", edit)).await;
    let stores = daemon.kit.stores.clone().unwrap();
    assert_eq!(
        stores.metaskill_edits(5).unwrap(),
        Vec::new(),
        "the trial has no edit tool"
    );
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let block = littleguy_core::task_skill::block(WRITTEN).unwrap();
    assert!(first_message(&state).contains(&block));
    let rows = stores.task_skills(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, littleguy_stores::task_skills::FROM_TRIAL);
    daemon
        .handle_request(
            UID,
            request("a-2", "use write_task_skill {\"task\": \"Sort.\"}"),
        )
        .await;
    assert_eq!(
        writer.seen.lock().unwrap().len(),
        2,
        "the second op wrote its own skill, and no tool wrote a third"
    );
}

/// Outside a trial, the metaskill mode offers the edit tool, and its edit
/// waits with its eval run.
#[tokio::test(flavor = "multi_thread")]
async fn the_metaskill_mode_offers_the_edit_tool() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut daemon = open_writer(dir.path(), &metaskill_config(false), &writer).await;
    let edit = "use propose_metaskill_edit {\"section\": \"Repair once\", \"text\": \"Retry once with another tool.\", \"null_hypothesis\": \"No retry.\", \"evals\": [{\"task\": \"t\", \"checks\": [{\"contains\": \"x\"}]}]}";
    daemon.handle_request(UID, request("e-1", edit)).await;
    let stores = daemon.kit.stores.as_ref().unwrap();
    let edits = stores.metaskill_edits(5).unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].section, "Repair once");
    assert_eq!(edits[0].run_state.as_deref(), Some("queued"));
}

/// Issue #383: with no `[refine]`, task skills were written and billed, but
/// the owner was told that skills are off.
#[tokio::test(flavor = "multi_thread")]
async fn with_no_refine_section_the_owner_sees_and_edits_the_metaskill() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut config = metaskill_config(false);
    config.refine = None;
    let mut daemon = open_writer(dir.path(), &config, &writer).await;
    let shelf = dir.path().join("skills");
    crate::skills::write(&shelf, "triage-inbox", "Sort.", "\"x\"", "mark").unwrap();
    let edit = "use propose_metaskill_edit {\"section\": \"Repair once\", \"text\": \"Retry once with another tool.\", \"null_hypothesis\": \"No retry.\", \"evals\": [{\"task\": \"t\", \"checks\": [{\"contains\": \"x\"}]}]}";
    daemon.handle_request(UID, request("r-1", edit)).await;
    let task = "use write_task_skill {\"task\": \"Sort the inbox by date.\"}";
    daemon.handle_request(UID, request("r-2", task)).await;
    let seen = writer.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0].contains("# Kept skills\n\n(none)"),
        "the run has no load_skill, so the writer names no kept skill: {}",
        seen[0]
    );

    let Response::Metaskill { metaskill } = daemon.handle_request(UID, Request::Metaskill).await
    else {
        panic!("the metaskill is off");
    };
    assert_eq!(metaskill.mode, "metaskill");
    assert_eq!(metaskill.task_skills.len(), 1);
    assert_eq!(metaskill.edits.len(), 1);

    daemon.publish();
    let beside = daemon.reads().answer(UID, &Request::Skills).await.unwrap();
    for listed in [daemon.handle_request(UID, Request::Skills).await, beside] {
        assert_metaskill_only(&listed);
    }
    let id = metaskill.edits[0].id;
    let decline = Request::DecideMetaskillEdit {
        id,
        accept: false,
        anyway: false,
    };
    assert_metaskill_only(&daemon.handle_request(UID, decline).await);
    let text = format!("{}\n", metaskill.text.trim_end());
    let text = text.replacen("# Metaskill", "# My metaskill", 1);
    let write = Request::SetMetaskill { text: text.clone() };
    assert_metaskill_only(&daemon.handle_request(UID, write).await);
    assert_eq!(crate::metaskill::load(&shelf).unwrap().text, text);

    // The rest works on kept skills, which load only through the overlay.
    let retire = Request::RetireSkill {
        name: String::from("triage-inbox"),
    };
    for request in [retire, Request::CompareSkillModes] {
        let refused = daemon.handle_request(UID, request).await;
        assert!(
            matches!(&refused, Response::Error { message } if message.contains("[refine]")),
            "a kept-skill request without `[refine]` is refused"
        );
    }
}

/// Checks that `listed` carries the metaskill and says that no kept skill
/// loads.
fn assert_metaskill_only(listed: &Response) {
    let Response::Skills {
        metaskill: Some(_),
        sync_failure: Some(failure),
        ..
    } = listed
    else {
        panic!("no listing with the metaskill and the reason");
    };
    assert!(failure.contains("[refine]"), "the reason names the section");
}

/// In shelf mode nothing writes a task skill, so with no `[refine]` the
/// metaskill is off with the skills.
#[tokio::test(flavor = "multi_thread")]
async fn the_shelf_mode_with_no_refine_section_has_skills_off() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Arc::new(Scripted::new(|_| Some(String::from(WRITTEN))));
    let mut config = metaskill_config(false);
    config.refine = None;
    config.skills.mode = littleguy_core::config::SkillMode::Shelf;
    let mut daemon = open_writer(dir.path(), &config, &writer).await;
    assert!(matches!(
        daemon.handle_request(UID, Request::Skills).await,
        Response::Off { message } if message.contains("[refine]")
    ));
    assert!(matches!(
        daemon.handle_request(UID, Request::Metaskill).await,
        Response::Error { message } if message.contains("[refine]")
    ));
}
