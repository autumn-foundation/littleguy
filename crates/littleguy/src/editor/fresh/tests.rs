use clap::Parser as _;
use littleguy_acp::wire::Request;

use super::*;

fn acp_args(words: &[&str]) -> crate::AcpArgs {
    match crate::Cli::try_parse_from(words).unwrap().command {
        crate::Command::Acp(args) => args,
        other => panic!("not acp: {other:?}"),
    }
}

#[test]
fn the_cli_reads_run_and_the_flags_of_serve() {
    let plain = acp_args(&["lg", "acp"]);
    assert!(!plain.run);
    let run = acp_args(&["lg", "acp", "--run", "--model", "offline", "--db", "x.db"]);
    assert!(run.run);
    assert_eq!(run.serve.db.as_deref(), Some(std::path::Path::new("x.db")));
}

#[test]
fn a_fresh_assistant_takes_no_database() {
    let args = acp_args(&["lg", "acp", "--run", "--db", "x.db"]);
    let env = Env::from_process();
    let error = Setup::new(&args.serve, &env).unwrap_err();
    assert!(format!("{error:#}").contains("no --db"), "{error:#}");
}

/// The removal of a session folder takes each file in it, and a folder
/// that is gone is not an error.
#[test]
fn a_session_folder_goes_with_its_files_and_twice_is_fine() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("session");
    std::fs::create_dir_all(folder.join("memory")).unwrap();
    std::fs::write(folder.join("lg.db"), b"db").unwrap();
    std::fs::write(folder.join("memory").join("index"), b"i").unwrap();
    remove_folder(&folder).unwrap();
    assert!(!folder.exists());
    remove_folder(&folder).unwrap();
}

/// A config with a section that `lg run` never starts fails at the start.
#[test]
fn a_section_that_a_fresh_assistant_does_not_start_fails_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("lg.toml");
    std::fs::write(&config, "owner = \"mark\"\n\n[hooks]\n").unwrap();
    let path = config.display().to_string();
    let args = acp_args(&["lg", "acp", "--run", "--config", &path]);
    let error = Setup::new(&args.serve, &Env::from_process()).unwrap_err();
    assert!(format!("{error:#}").contains("[hooks]"), "{error:#}");
}

/// Each fresh assistant answers on its own socket, in its own folder, and
/// the folder goes with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_assistant_answers_and_its_folder_goes_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("lg.toml");
    std::fs::write(&config, "owner = \"mark\"\n").unwrap();
    let path = config.display().to_string();
    let args = acp_args(&[
        "lg", "acp", "--run", "--model", "offline", "--config", &path,
    ]);
    let setup = Setup::new(&args.serve, &Env::from_process()).unwrap();
    let first = Fresh::open(&setup).await.unwrap();
    let second = Fresh::open(&setup).await.unwrap();
    assert_ne!(first.folder(), second.folder());
    let ask = || Request::EditorCommand {
        line: String::from("/lately 1"),
    };
    let answer = first.call(ask()).await.unwrap();
    assert!(matches!(answer, Response::Reply { .. }), "{answer:?}");
    let folder = first.folder().to_path_buf();
    assert!(folder.join("lg.db").exists());
    drop(first);
    // The loop can still write a file while it stops. The task of the loop
    // removes the folder again when the loop ends, so the folder goes soon.
    let gone = async {
        while folder.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), gone)
        .await
        .expect("the folder goes with the session");
    let answer = second.call(ask()).await.unwrap();
    assert!(matches!(answer, Response::Reply { .. }), "{answer:?}");
}

/// Zed, end to end: two sessions each get their own assistant, and each
/// prompt ends its turn with an answer.
#[tokio::test(flavor = "multi_thread")]
async fn each_session_of_an_editor_talks_to_its_own_fresh_assistant() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("lg.toml");
    std::fs::write(&config, "owner = \"mark\"\n").unwrap();
    let path = config.display().to_string();
    let args = acp_args(&[
        "lg", "acp", "--run", "--model", "offline", "--config", &path,
    ]);
    let setup = Arc::new(Setup::new(&args.serve, &Env::from_process()).unwrap());
    let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&opened);
    let open: littleguy_acp::bridge::Opener<Fresh> = Arc::new(move |_cwd| {
        let setup = Arc::clone(&setup);
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            Fresh::open(&setup)
                .await
                .map_err(|error| DaemonError::Unreachable(format!("{error:#}")))
        })
    });
    let (agent, editor) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(agent);
    let bridge = littleguy_acp::Bridge::fresh(open);
    tokio::spawn(littleguy_acp::rpc::serve(read, write, Arc::new(bridge)));
    let (read, mut write) = tokio::io::split(editor);
    let mut lines = BufReader::new(read).lines();
    let mut ask = async |id: u64, method: &str, params: serde_json::Value| {
        let line =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    };
    ask(1, "initialize", serde_json::json!({"protocolVersion": 1})).await;
    let mut sessions = Vec::new();
    for id in [2, 3] {
        ask(
            id,
            "session/new",
            serde_json::json!({"cwd": "/w", "mcpServers": []}),
        )
        .await;
    }
    let mut stops = Vec::new();
    loop {
        let line = tokio::time::timeout(std::time::Duration::from_secs(30), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let message: serde_json::Value = serde_json::from_str(&line).unwrap();
        match message["id"].as_u64() {
            Some(2 | 3) if message.get("method").is_none() => {
                sessions.push(message["result"]["sessionId"].as_str().unwrap().to_owned());
                if sessions.len() == 2 {
                    for (n, session) in sessions.iter().enumerate() {
                        let prompt = serde_json::json!({"sessionId": session, "prompt": [{"type": "text", "text": "hello"}]});
                        ask(10 + n as u64, "session/prompt", prompt).await;
                    }
                }
            }
            Some(10 | 11) => {
                stops.push(message["result"]["stopReason"].clone());
                if stops.len() == 2 {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(stops, ["end_turn", "end_turn"]);
    assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// A session that goes while its op waits for the editor ends that wait,
/// so the loop can take its shutdown.
#[tokio::test]
async fn a_session_that_goes_ends_the_wait_of_its_op() {
    let live = Arc::new(daemon::live::Live::default());
    let (tx, _rx) = mpsc::channel(8);
    live.watch_tools(
        "m-1",
        tx,
        Some(crate::protocol::EditorFolder {
            cwd: String::from("/w"),
            read: true,
            write: true,
            terminal: false,
            cancels: true,
        }),
    );
    live.begin("m-1");
    live.expect("r");
    let (_, answer) = live.ask();
    let dir = tempfile::tempdir().unwrap();
    let held = Held {
        live: Some(Arc::clone(&live)),
        stop: None,
        dir: dir.path().join("gone"),
    };
    drop(held);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), answer)
        .await
        .expect("the wait ends at once")
        .unwrap();
    assert!(
        matches!(answer, crate::protocol::EditorAnswer::Failed { ref message } if message == daemon::live::STOPPED),
        "{answer:?}"
    );
}

/// When the loop of an assistant ends, no task of the loop holds the
/// memory. So the lock of the memory is free at once, and no late write
/// puts a file back in the folder of a session.
#[cfg(feature = "aletheia")]
#[tokio::test(flavor = "current_thread")]
async fn the_memory_is_free_when_the_loop_ends() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("lg.toml");
    std::fs::write(&config, "owner = \"mark\"\n").unwrap();
    let path = config.display().to_string();
    let args = acp_args(&[
        "lg", "acp", "--run", "--model", "offline", "--config", &path,
    ]);
    let setup = Setup::new(&args.serve, &Env::from_process()).unwrap();
    let db = dir.path().join("lg.db");
    let opened = one_shot::open(
        &setup.config,
        setup.folder.as_deref(),
        &setup.serve,
        &db,
        setup.uid,
        one_shot::Trial::default(),
        None,
    )
    .await
    .unwrap();
    let listener = daemon::bind(&dir.path().join("lg.sock")).await.unwrap();
    let (_, jobs) = daemon::jobs(setup.uid);
    // The upkeep of the memory starts with the loop, and the loop then stops.
    let stop = tokio::time::sleep(std::time::Duration::from_millis(200));
    daemon::run(opened, listener, daemon::Links::default(), None, jobs, stop)
        .await
        .unwrap();
    let memory = littleguy_stores::aletheia::path_for(&db);
    let lock = memory.with_file_name(format!("{}.lock", littleguy_stores::aletheia::DIRECTORY));
    let file = std::fs::File::open(&lock).unwrap();
    file.try_lock().unwrap();
}
