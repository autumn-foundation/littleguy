use std::os::unix::fs::PermissionsExt as _;

use littleguy_core::OwnerName;

use super::*;

fn state(stop: Option<AgentStop>) -> AgentState {
    let mut state = AgentState::default();
    state.last_stop = stop;
    state
}

/// `env` with `$USER` set to `user`.
fn user(env: &Env, user: &str) -> Env {
    Env {
        user: Some(String::from(user)),
        ..env.clone()
    }
}

fn reply(text: &str) -> Response {
    Response::Reply {
        text: String::from(text),
        usage: None,
    }
}

#[test]
fn a_dash_reads_the_task_from_stdin_and_a_task_is_trimmed() {
    assert_eq!(task_text("-", &b"  fix it\n"[..]).unwrap(), "fix it");
    assert_eq!(task_text(" fix it ", &b"unread"[..]).unwrap(), "fix it");
    assert!(task_text("-", &b" \n"[..]).is_err());
    assert!(task_text("  ", &b""[..]).is_err());
}

#[test]
fn with_no_config_the_owner_is_the_user_else_lg() {
    let dir = tempfile::tempdir().unwrap();
    let homeless = Env::default();
    let loaded = run_config(None, None, &homeless).unwrap();
    assert_eq!(loaded.config.owner.as_str(), DEFAULT_OWNER);
    // With no home, there is no folder of a default file.
    assert_eq!(loaded.folder, None);
    let loaded = run_config(None, None, &user(&homeless, " ")).unwrap();
    assert_eq!(loaded.config.owner.as_str(), DEFAULT_OWNER);
    let loaded = run_config(None, None, &user(&homeless, "ana")).unwrap();
    assert_eq!(loaded.config.owner.as_str(), "ana");
    // A home with no config file is the same.
    let home = Env {
        home: Some(dir.path().to_path_buf()),
        ..Env::default()
    };
    let loaded = run_config(None, None, &user(&home, "ana")).unwrap();
    assert_eq!(loaded.config.owner.as_str(), "ana");
    // `lg serve` uses the folder of the default file before the file
    // exists, so a task does too.
    assert_eq!(loaded.folder, Some(dir.path().join(".config/littleguy")));
}

/// The folder of the file that a task read holds its skills, its scripts
/// and its projects, as for `lg serve`.
#[test]
fn the_default_file_and_an_explicit_file_are_read_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env {
        config_home: Some(dir.path().to_path_buf()),
        ..Env::default()
    };
    let default = dir.path().join("littleguy/lg.toml");
    std::fs::create_dir_all(default.parent().unwrap()).unwrap();
    std::fs::write(&default, "owner = \"dora\"\n").unwrap();
    let loaded = run_config(None, None, &env).unwrap();
    assert_eq!(loaded.config.owner.as_str(), "dora");
    assert_eq!(loaded.folder, default.parent().map(Path::to_path_buf));
    let explicit = dir.path().join("other.toml");
    std::fs::write(&explicit, "owner = \"eve\"\nmax_steps = 9\n").unwrap();
    let loaded = run_config(Some(&explicit), None, &env).unwrap();
    assert_eq!(loaded.config.owner.as_str(), "eve");
    assert_eq!(loaded.config.max_steps, Some(9));
    assert_eq!(loaded.folder, Some(dir.path().to_path_buf()));
}

/// Issue 123: a config that names no owner gets the owner of a missing
/// config: `$USER`, else `lg`.
#[test]
fn a_config_without_owner_takes_the_user_else_lg() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, "max_steps = 9\n").unwrap();
    let loaded = run_config(Some(&file), None, &user(&Env::default(), "ana")).unwrap();
    assert_eq!(loaded.config.owner.as_str(), "ana");
    assert_eq!(loaded.config.max_steps, Some(9));
    let loaded = run_config(Some(&file), None, &user(&Env::default(), " ")).unwrap();
    assert_eq!(loaded.config.owner.as_str(), DEFAULT_OWNER);
    let text = Env {
        config_text: Some(String::from("max_steps = 9\n")),
        ..Env::default()
    };
    let loaded = run_config(None, None, &text).unwrap();
    assert_eq!(loaded.config.owner.as_str(), DEFAULT_OWNER);
}

#[test]
fn the_config_text_of_the_environment_is_read_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env {
        data_home: Some(dir.path().to_path_buf()),
        config_text: Some(String::from("owner = \"fay\"\n")),
        ..Env::default()
    };
    let loaded = run_config(None, None, &env).unwrap();
    assert_eq!(loaded.config.owner.as_str(), "fay");
    // `lg serve` writes the text to its data folder and uses that folder.
    // A task uses the folder too, but writes nothing.
    assert_eq!(loaded.folder, Some(dir.path().join("littleguy")));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    // With no home, the text has no folder.
    let homeless = Env {
        config_text: env.config_text.clone(),
        ..Env::default()
    };
    assert_eq!(run_config(None, None, &homeless).unwrap().folder, None);
    let error = run_config(Some(Path::new("/c.toml")), None, &env).unwrap_err();
    assert!(error.to_string().contains("not both"), "{error}");
    let bad = Env {
        config_text: Some(String::from("owner = ")),
        ..Env::default()
    };
    assert!(run_config(None, None, &bad).is_err());
}

#[test]
fn lg_run_places_the_folders_at_the_folder_of_the_original_config() {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("copy.toml");
    std::fs::write(
        &copy,
        "owner = \"qa\"\n[skills]\ndir = \"skills\"\n[sandbox]\nbackend = \"process\"\n\
         [scripts]\ndir = \"~/s\"",
    )
    .unwrap();
    let env = Env {
        home: Some(PathBuf::from("/home/qa")),
        ..Env::default()
    };
    // An eval trial runs on a copy, and `--config-folder` names the folder
    // of the original.
    let original = Path::new("/etc/lg");
    let loaded = run_config(Some(&copy), Some(original), &env).unwrap();
    assert_eq!(loaded.folder.as_deref(), Some(original));
    assert_eq!(loaded.config.skills.dir, Some(original.join("skills")));
    assert_eq!(
        loaded.config.scripts.unwrap().dir,
        Some(PathBuf::from("/home/qa/s"))
    );
    // With no flag, the folder of the file is the base.
    let loaded = run_config(Some(&copy), None, &env).unwrap();
    assert_eq!(loaded.config.skills.dir, Some(dir.path().join("skills")));
    // With no HOME, `~` fails the run.
    let error = run_config(Some(&copy), None, &Env::default()).unwrap_err();
    assert!(format!("{error:#}").contains("[scripts] dir"), "{error:#}");
}

#[test]
fn a_relative_skills_dir_flag_starts_at_the_working_folder() {
    use clap::Parser as _;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, "owner = \"qa\"\n[skills]\ndir = \"skills\"").unwrap();
    let crate::Command::Run(args) =
        crate::Cli::try_parse_from(["lg", "run", "--skills-dir", "mine", "task"])
            .unwrap()
            .command
    else {
        unreachable!()
    };
    let mut config = run_config(Some(&file), None, &Env::default())
        .unwrap()
        .config;
    assert_eq!(config.skills.dir, Some(dir.path().join("skills")));
    apply_flags(&mut config, &args);
    assert_eq!(config.skills.dir, Some(PathBuf::from("mine")));
}

#[test]
fn a_relative_config_folder_joins_once() {
    // `--config conf/lg.toml` gives the relative folder `conf`. The daemon
    // joins a relative `dir` to its config folder again, so `run_config`
    // makes the folder absolute first.
    let cwd = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, "owner = \"qa\"\n[skills]\ndir = \"skills\"").unwrap();
    let loaded = run_config(Some(&file), Some(Path::new("conf")), &Env::default()).unwrap();
    assert_eq!(loaded.folder, Some(cwd.join("conf")));
    assert_eq!(loaded.config.skills.dir, Some(cwd.join("conf/skills")));
}

#[test]
fn each_section_that_lg_run_does_not_start_is_refused_by_name() {
    let cases: [(&str, &[&str]); 7] = [
        ("[hooks]\n", &["[hooks]"]),
        (
            "[hooks]\nowner_token_env = \"O\"\n\
             [chat_relay]\nurl = \"https://zerg.example/chat/v1\"\nbearer_env = \"T\"\n",
            &["[hooks]", "[chat_relay]"],
        ),
        ("[sandbox]\nbackend = \"process\"\n[jobs]\n", &["[jobs]"]),
        ("[council]\n", &["[council]"]),
        ("[san_mateo]\n", &["[san_mateo]"]),
        (
            "[durability.replica]\npath = \"/mnt/replica\"\n",
            &["[durability]"],
        ),
        (
            "[[camel.route]]\nid = \"t\"\nfrom = \"timer:t?period=60000\"\n",
            &["[[camel.route]]"],
        ),
    ];
    for (text, sections) in cases {
        let config = Config::parse(&format!("owner = \"mark\"\n{text}")).unwrap();
        assert_eq!(unstarted(&config), sections, "{text}");
        let error = refuse_unstarted(&config).unwrap_err().to_string();
        for section in sections {
            assert!(error.contains(section), "{error}");
        }
    }
    let config =
        Config::parse("owner = \"mark\"\n[hooks]\n[sandbox]\nbackend = \"process\"\n[jobs]\n")
            .unwrap();
    let error = refuse_unstarted(&config).unwrap_err().to_string();
    assert!(error.contains("[hooks], [jobs]"), "{error}");
    assert!(error.contains("them"), "{error}");
}

#[test]
fn the_sections_that_act_on_ticks_alone_or_in_the_op_pass() {
    let text = "owner = \"mark\"\n\
                [memory]\nenabled = false\n\
                [heartbeat]\nevery_minutes = 30\n\
                [tools]\nfiles = false\n";
    let config = Config::parse(text).unwrap();
    assert_eq!(unstarted(&config), Vec::<&str>::new());
    refuse_unstarted(&Config::for_owner(OwnerName::new("mark").unwrap())).unwrap();
}

#[test]
fn a_completed_reply_is_the_only_success() {
    let done = Ending::of(
        Ok(&reply("Fixed.")),
        Some(&state(Some(AgentStop::Completed))),
        None,
    );
    assert_eq!(done.answer.as_deref(), Some("Fixed."));
    assert_eq!(done.failure, None);
    assert_eq!(done.stop, "completed");
    // A reply with no stop on record still counts.
    assert_eq!(Ending::of(Ok(&reply("ok")), None, None).failure, None);
}

#[test]
fn a_reply_that_stopped_early_prints_its_text_and_fails() {
    let early = Ending::of(
        Ok(&reply("Half done.\n\n(I stopped early: ...)")),
        Some(&state(Some(AgentStop::StepsExhausted))),
        None,
    );
    assert!(early.answer.is_some());
    assert!(early.failure.unwrap().contains("steps_exhausted"));
    assert_eq!(early.stop, "steps_exhausted");
}

/// The hint of a chat, "Ask me to go on", fits no caller of `lg run`. Only
/// the hint of the daemon goes: the same words of the model stay.
#[test]
fn the_hint_to_go_on_becomes_the_flag_of_lg_run() {
    let out = Response::NoAnswer {
        reason: format!("I used every round{}", daemon::GO_ON),
    };
    let fresh = Ending::of(Ok(&out), None, None).advise(false);
    assert_eq!(
        fresh.failure.as_deref(),
        Some("no answer: I used every round. Raise --max-steps to give the task more")
    );
    let kept = Ending::of(Ok(&out), None, None).advise(true);
    let failure = kept.failure.unwrap();
    assert!(failure.contains("same --db to go on"), "{failure}");

    let part = reply(&format!(
        "Ask me to go on.\n\n(I stopped early: no rounds{}.)",
        daemon::GO_ON
    ));
    let part = Ending::of(
        Ok(&part),
        Some(&state(Some(AgentStop::StepsExhausted))),
        None,
    )
    .advise(false);
    assert_eq!(
        part.answer.as_deref(),
        Some("Ask me to go on.\n\n(I stopped early: no rounds.)")
    );
    assert!(part.failure.unwrap().contains("--max-steps"));

    let done = Ending::of(Ok(&reply("Done. Ask me to go on")), None, None).advise(false);
    assert_eq!(done.answer.as_deref(), Some("Done. Ask me to go on"));
    assert_eq!(done.failure, None);
}

#[test]
fn every_other_answer_fails() {
    let failure = |response: Response| {
        Ending::of(Ok(&response), Some(&state(None)), None)
            .failure
            .unwrap()
    };
    assert!(
        failure(Response::NoAnswer {
            reason: String::from("HTTP 400: bad")
        })
        .contains("HTTP 400: bad")
    );
    assert!(
        failure(Response::Error {
            message: String::from("disk full")
        })
        .contains("disk full")
    );
    assert!(failure(Response::Dropped).contains("dropped"));
    assert!(failure(Response::Duplicate { last_answer: None }).contains("--message-id"));
    assert!(
        failure(Response::Busy {
            approval: 4,
            connect: None
        })
        .contains("#4")
    );
    let waits = Ending::of(
        Ok(&Response::Waiting {
            approval: 3,
            connect: None,
        }),
        None,
        Some("`run_code` (rm -rf /)"),
    );
    let text = waits.failure.unwrap();
    assert!(text.contains("`run_code` (rm -rf /)"), "{text}");
    assert!(text.contains("#3"), "{text}");
    assert!(text.contains("cannot approve"), "{text}");
    assert_eq!(waits.stop, "waiting");
    let connect = failure(Response::Waiting {
        approval: 3,
        connect: Some(crate::protocol::ConnectNeed {
            integration: Some(String::from("acme")),
        }),
    });
    assert!(connect.contains("`lg connect acme`"), "{connect}");
    assert!(!connect.contains("[sandbox]"), "{connect}");
    assert_eq!(waits.answer, None);
}

#[test]
fn a_task_past_its_timeout_fails_and_says_so() {
    let late = Ending::of(Err(&Cut::Timeout(30)), Some(&state(None)), None);
    assert_eq!(late.answer, None);
    assert!(late.failure.unwrap().contains("--timeout 30s"));
    assert_eq!(late.stop, "timed out");
    assert_eq!(Cut::Timeout(30).status(), 1);
}

#[test]
fn a_task_that_a_signal_stopped_fails_with_the_status_of_the_signal() {
    let cut = Cut::Signal(stop::Signal::Terminate);
    let stopped = Ending::of(Err(&cut), None, None);
    assert_eq!(stopped.answer, None);
    assert!(stopped.failure.unwrap().contains("SIGTERM"));
    assert_eq!(stopped.stop, "stopped by SIGTERM");
    assert_eq!(cut.status(), 143);
}

/// A stdout that takes nothing, as a full disk does.
struct Full;

impl std::io::Write for Full {
    fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::from_raw_os_error(28))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn an_answer_that_cannot_be_written_is_a_failure() {
    let done = Ending::of(Ok(&reply("Fixed.")), None, None);
    let mut out = Vec::new();
    assert!(report(&done, None, Duration::ZERO, &mut out));
    assert_eq!(out, b"Fixed.\n");
    assert!(!report(&done, None, Duration::ZERO, &mut Full));
    // With no answer to write, nothing fails to be written.
    let late = Ending::of(Err(&Cut::Timeout(1)), None, None);
    assert!(report(&late, None, Duration::ZERO, &mut Full));
}

#[test]
fn a_fresh_place_is_private_and_goes_at_the_end() {
    let base = tempfile::tempdir().unwrap();
    let dir = fresh_dir(base.path()).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert!(
        dir.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&format!("lg-run-{}-", std::process::id()))
    );
    let place = Place {
        db: dir.join("lg.db"),
        made: Some(dir.clone()),
    };
    std::fs::write(&place.db, b"x").unwrap();
    drop(place);
    assert!(!dir.exists());
    // A database that the caller named stays.
    let kept = base.path().join("kept.db");
    std::fs::write(&kept, b"x").unwrap();
    drop(Place::new(Some(kept.clone())).unwrap());
    assert!(kept.exists());
}

#[cfg(feature = "trajectory")]
#[test]
fn the_model_of_a_trajectory_names_its_provider() {
    use clap::Parser as _;
    let args = |words: &[&str]| {
        let mut all = vec!["lg", "serve"];
        all.extend_from_slice(words);
        match crate::Cli::try_parse_from(all).unwrap().command {
            crate::Command::Serve(args) => args,
            _ => unreachable!(),
        }
    };
    assert_eq!(
        model_label(&args(&["--model", "openai", "--model-name", "gpt-x"])),
        "openai:gpt-x"
    );
    assert_eq!(
        model_label(&args(&[])),
        format!("offline:{}", littleguy_models::offline::OFFLINE_MODEL_ID)
    );
}

#[cfg(feature = "trajectory")]
#[test]
fn only_an_answer_before_the_op_means_that_the_task_ran_no_op() {
    for response in [
        Response::Busy {
            approval: 1,
            connect: None,
        },
        Response::Duplicate { last_answer: None },
        Response::Dropped,
    ] {
        assert!(ran_no_op(Ok(&response)), "the response ran no op");
    }
    // These ran an op, or may have: the export checks its message id.
    for response in [
        reply("ok"),
        Response::Waiting {
            approval: 1,
            connect: None,
        },
        Response::Error {
            message: String::from("x"),
        },
        Response::NoAnswer {
            reason: String::from("x"),
        },
    ] {
        assert!(!ran_no_op(Ok(&response)), "the response ran an op");
    }
    assert!(!ran_no_op(Err(&Cut::Timeout(1))));
}
