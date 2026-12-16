//! The `run_code` tool of the host backend.

use autumn_harvest_agent::RunId;
use littleguy_core::{
    RunEnv, RunLimits, SandboxApprove, SandboxBackend as Kind, SandboxConfig, SandboxFiles,
    SandboxLimits,
};

use super::*;

/// A runtime of the host backend in `dir`.
fn runtime(dir: &Path) -> Arc<SandboxRuntime> {
    let config = SandboxConfig {
        backend: Kind::Host {
            work_dir: Some(dir.to_path_buf()),
        },
        network: true,
        approve: SandboxApprove::Dangerous,
        files: SandboxFiles::Shared,
        limits: SandboxLimits {
            default: RunLimits {
                output_kib: Some(64),
                ..RunLimits::default()
            },
            max: RunLimits::default(),
        },
        env: RunEnv::default(),
    };
    crate::sandbox::runtime(&config, &[], &crate::sandbox::ToolchainWatch::default()).unwrap()
}

fn ctx() -> ToolContext {
    ToolContext {
        run_id: RunId::new("run-1"),
        call_id: String::from("c-1"),
        session_id: None,
        step: 2,
        workspace: None,
    }
}

#[test]
fn the_tool_says_what_the_host_does_unlike_the_engine_tool() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let tool = HostCode::new(Arc::clone(&runtime), dir.path());
    let engine = SandboxTool::new(Arc::clone(&runtime));
    assert_eq!(tool.name(), crate::sandbox::TOOL);
    assert_eq!(tool.name(), engine.name(), "the gate holds it by name");
    assert_ne!(tool.description(), engine.description());
    let text = tool.description();
    for part in [
        dir.path().to_str().unwrap(),
        "persist",
        "no isolation",
        "network",
        "sh",
        "ms at most",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("isolated sandbox"), "{text}");
    assert!(!text.contains("starts clean"), "{text}");
    assert_eq!(tool.input_schema(), engine.input_schema());
    assert!(!tool.uses_workspace(), "the workspace is never mounted");
    assert!(engine.uses_workspace());
    assert_eq!(tool.effect(), ToolEffect::External);
}

#[tokio::test]
async fn the_view_holds_each_stream_whole_and_the_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let tool = HostCode::new(Arc::clone(&runtime), dir.path());
    let input = json!({
        "runtime": "sh",
        "code": "head -c 5000 /dev/zero | tr '\\0' a; echo oops >&2; \
                 echo \"$HARVEST_IDEMPOTENCY_KEY\" > key.txt; exit 4",
        "outputs": ["key.txt", "gone.txt"],
    });
    let view = tool.execute(input.clone(), &ctx()).await.unwrap();
    assert_eq!(view["status"], json!({"kind": "exited", "code": 4}));
    assert_eq!(view["exit_code"], 4);
    assert_eq!(view["stdout"].as_str().map(str::len), Some(5000));
    assert_eq!(view["stdout_truncated"], false);
    assert_eq!(view["stderr"], "oops\n");
    assert_eq!(view["outputs"][0]["path"], "key.txt");
    assert_eq!(view["outputs"][0]["text"], "run-1:2:c-1\n");
    assert_eq!(view["skipped_outputs"][0]["path"], "gone.txt");
    assert!(view["duration_ms"].is_u64());
    // The engine view cuts the same stream to 2000 characters.
    let engine = SandboxTool::new(runtime)
        .execute(input, &ctx())
        .await
        .unwrap();
    assert!(
        engine["stdout"].as_str().map_or(0, str::len) < 5000,
        "{engine}"
    );
    assert_ne!(view, engine);
}

#[tokio::test]
async fn a_bad_input_is_a_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    let tool = HostCode::new(runtime(dir.path()), dir.path());
    let error = tool
        .execute(json!({"runtime": "sh", "nope": 1}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Tool);
    let denied = tool
        .execute(json!({"runtime": "cobol", "code": "x"}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::Tool, "{denied:?}");
}

// Regression: an empty call got "missing field `runtime`", and coder
// agents sent the same empty call again tick after tick. The error now
// says what the call needs, why it came empty and what to do instead.
#[tokio::test]
async fn an_empty_call_says_what_it_needs_and_why_it_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let tool = HostCode::new(runtime(dir.path()), dir.path());
    for (input, missing) in [
        (json!({}), "`runtime` and `code`"),
        (json!(null), "`runtime` and `code`"),
        (json!({"code": "ls"}), "`runtime`"),
        (json!({"runtime": "sh"}), "`code`"),
        (json!({"runtime": "sh", "code": "  "}), "`code`"),
        (json!({"runtime": " ", "code": "ls"}), "`runtime`"),
    ] {
        let error = tool.execute(input.clone(), &ctx()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool, "{input}");
        let text = error.message();
        for part in [missing, "sh", "cut", "Do not send", "shorter"] {
            assert!(text.contains(part), "{input}: {part}: {text}");
        }
    }
    // Nothing ran, so the work folder holds no file.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_signal_or_a_timeout_has_no_exit_code() {
    let outcome = |status| SandboxOutcome {
        status,
        stdout: String::new(),
        stderr: String::new(),
        stdout_bytes: 0,
        stderr_bytes: 0,
        stdout_truncated: false,
        stderr_truncated: false,
        outputs: vec![autumn_harvest::sandbox::OutputFile {
            path: String::from("blob"),
            content: vec![0xff, 0xfe],
        }],
        skipped_outputs: Vec::new(),
        duration_ms: 1,
        isolation: autumn_harvest::sandbox::IsolationLevel::Process,
        image: None,
    };
    let killed = view(&outcome(RunStatus::Signaled { signal: 9 }));
    assert_eq!(killed["exit_code"], Value::Null);
    assert_eq!(killed["outputs"][0]["binary"], true);
    let late = view(&outcome(RunStatus::TimedOut));
    assert_eq!(late["exit_code"], Value::Null);
    assert_eq!(late["status"]["kind"], "timed_out");
}
