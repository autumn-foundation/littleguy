//! The `host` backend on this machine. These tests never skip: the backend
//! needs no namespace.

use std::sync::Arc;

use autumn_harvest::sandbox::{SandboxPolicy, SandboxRequest, SandboxRuntime};
use littleguy_core::{
    RunEnv, RunLimits, SandboxApprove, SandboxBackend as Kind, SandboxConfig, SandboxFiles,
    SandboxLimits,
};

use super::*;

/// The `[sandbox]` of the host backend in `dir`, with `limits` as the
/// default limits of a call.
fn config(dir: &Path, limits: RunLimits) -> SandboxConfig {
    SandboxConfig {
        backend: Kind::Host {
            work_dir: Some(dir.to_path_buf()),
        },
        network: true,
        approve: SandboxApprove::Dangerous,
        files: SandboxFiles::Shared,
        limits: SandboxLimits {
            default: limits,
            max: RunLimits::default(),
        },
        env: RunEnv::default(),
    }
}

/// A work folder, a scratch root, and a runtime of the host backend on
/// them with `parent` as the environment of `lg`.
struct Host {
    work: tempfile::TempDir,
    scratch: tempfile::TempDir,
    runtime: Arc<SandboxRuntime>,
}

impl Host {
    fn new(parent: Vec<(OsString, OsString)>, limits: RunLimits) -> Self {
        let work = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let backend = HostBackend::with_env(
            work.path().to_path_buf(),
            scratch.path().to_path_buf(),
            parent,
            &[],
        );
        let runtime =
            crate::sandbox::runtime_on(Arc::new(backend), &config(work.path(), limits)).unwrap();
        Self {
            work,
            scratch,
            runtime,
        }
    }

    fn plain() -> Self {
        Self::new(std::env::vars_os().collect(), RunLimits::default())
    }

    async fn sh(&self, code: &str) -> SandboxOutcome {
        self.run(&SandboxRequest::new("sh", code)).await
    }

    async fn run(&self, request: &SandboxRequest) -> SandboxOutcome {
        self.runtime
            .run(request, &CancellationToken::new())
            .await
            .unwrap()
    }

    /// The canonical work folder, as `pwd -P` prints it.
    fn work_dir(&self) -> PathBuf {
        self.work.path().canonicalize().unwrap()
    }
}

/// Whether the process `pid` dies within 5 s. A kill sends its signal and
/// returns. The target leaves the run queue a moment later, on another
/// CPU, so one read of its state right after the kill races it.
async fn dies(pid: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if is_dead(pid) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether the process `pid` is gone, or a zombie that no longer runs.
#[cfg(target_os = "linux")]
fn is_dead(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).map_or(true, |stat| {
        stat.rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().next())
            == Some("Z")
    })
}

/// Whether the process has exited and the system has reaped it.
#[cfg(target_os = "macos")]
fn is_dead(pid: &str) -> bool {
    let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
    rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH)
}

#[tokio::test]
async fn the_code_runs_in_the_work_dir() {
    let host = Host::plain();
    let out = host.sh("pwd -P; echo \"$PWD\"").await;
    assert_eq!(out.status, RunStatus::Exited { code: 0 }, "{out:?}");
    let lines: Vec<&str> = out.stdout.lines().collect();
    let dir = host.work_dir();
    assert_eq!(lines.first().copied(), dir.to_str(), "{out:?}");
    let pwd = Path::new(lines[1]).canonicalize().unwrap();
    assert_eq!(pwd, dir, "PWD names the work folder");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_confines_native_commands_and_their_output_files() {
    let work = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    std::fs::write(source.path().join("source.txt"), "source\n").unwrap();
    std::fs::write(outside.path().join("secret.txt"), "secret\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), work.path().join("link")).unwrap();
    let input = format!(
        "owner = \"mark\"\n[sandbox]\nbackend = \"seatbelt\"\nwork_dir = {:?}\nread_only = [{:?}]\napprove = \"dangerous\"",
        work.path(),
        source.path()
    );
    let config = littleguy_core::Config::parse(&input)
        .unwrap()
        .sandbox
        .unwrap();
    let runtime =
        crate::sandbox::runtime(&config, &[], &crate::sandbox::ToolchainWatch::default()).unwrap();
    let code = "set -eu\ncat \"$1/source.txt\"\ncat \"$2/secret.txt\" && exit 2\n\
                (echo wrong > \"$1/write.txt\") && exit 3\n\
                (echo wrong > \"$2/write.txt\") && exit 4\n\
                /usr/bin/nc -z -G 1 127.0.0.1 \"$3\" && exit 5\n\
                ln \"$1/source.txt\" linked.txt && exit 6\necho kept > result.txt";
    let request = SandboxRequest::new("sh", code)
        .with_arg(source.path().to_str().unwrap())
        .with_arg(outside.path().to_str().unwrap())
        .with_arg(port)
        .with_output("result.txt")
        .with_output("link/secret.txt");
    let outcome = runtime
        .run(&request, &CancellationToken::new())
        .await
        .unwrap();
    assert!(outcome.success(), "{outcome:?}");
    assert_eq!(outcome.stdout, "source\n");
    assert_eq!(outcome.outputs.len(), 1);
    assert_eq!(outcome.outputs[0].content, b"kept\n");
    assert_eq!(outcome.skipped_outputs[0].path, "link/secret.txt");
    assert!(!source.path().join("write.txt").exists());
    assert!(!outside.path().join("write.txt").exists());
    assert!(!work.path().join("linked.txt").exists());

    let socket = work.path().join("owner.sock");
    let _owner = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let config = littleguy_core::Config::parse(&format!("{input}\nnetwork = true\n"))
        .unwrap()
        .sandbox
        .unwrap();
    let runtime =
        crate::sandbox::runtime(&config, &[], &crate::sandbox::ToolchainWatch::default()).unwrap();
    let request = SandboxRequest::new(
        "sh",
        "set -eu\n/usr/bin/nc -z -G 1 127.0.0.1 \"$1\"\n\
         /usr/bin/nc -U -z -w 1 \"$2\" && exit 7\necho connected",
    )
    .with_arg(listener.local_addr().unwrap().port().to_string())
    .with_arg(socket.to_str().unwrap());
    let outcome = runtime
        .run(&request, &CancellationToken::new())
        .await
        .unwrap();
    assert!(outcome.success(), "{outcome:?}");
    assert_eq!(outcome.stdout, "connected\n");
}

/// Regression: a build beside `lg serve` took its share of each core, and
/// the store calls of the daemon waited behind the compilers.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_code_yields_the_cpu_to_lg() {
    let host = Host::plain();
    // Field 19 of the stat file is the nice value. A process that the code
    // starts inherits it.
    let outcome = host
        .sh("sleep 0.2; sh -c 'cut -d\" \" -f19 /proc/self/stat'")
        .await;
    assert_eq!(outcome.stdout.trim(), "19");
}

#[tokio::test]
async fn a_file_that_one_call_writes_reaches_the_next_call() {
    let host = Host::plain();
    let first = host.sh("echo kept > note.txt").await;
    assert!(first.success(), "{first:?}");
    assert_eq!(
        std::fs::read_to_string(host.work.path().join("note.txt")).unwrap(),
        "kept\n",
        "the file is on the disk of the work folder"
    );
    let second = host.sh("cat note.txt").await;
    assert_eq!(second.stdout, "kept\n", "{second:?}");
}

#[tokio::test]
async fn the_code_runs_as_the_user_of_lg() {
    let host = Host::plain();
    let out = host.sh("id -u; id -g").await;
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            rustix::process::getuid().as_raw().to_string(),
            rustix::process::getgid().as_raw().to_string()
        ],
        "{out:?}"
    );
}

#[test]
fn each_secret_of_lg_is_withheld() {
    for name in [
        "LG_HOOK_TOKEN",
        "LG_ANYTHING",
        "lg_lower",
        "HARVEST_IDEMPOTENCY_KEY",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "LG_BRAVE_API_KEY",
        "LG_SAN_MATEO_KEY",
        "DISCORD_BOT_TOKEN",
        "SLACK_BOT_TOKEN",
        "SLACK_APP_TOKEN",
        "SLACK_SIGNING_SECRET",
        "ZERG_MCP_TOKEN",
        "GITHUB_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "DB_PASSWORD",
        "GITHUB_PAT",
        "STRIPE_APIKEY",
        "PROXY_AUTH",
        "SENTRY_DSN",
        "DB_PASSWD",
        "OTEL_EXPORTER_OTLP_HEADERS",
        "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
        "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
        "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
        "PWD",
    ] {
        assert!(is_withheld(OsStr::new(name)), "{name}");
    }
    for name in [
        "PATH",
        "HOME",
        "USER",
        "LANG",
        "TERM",
        "CARGO_HOME",
        "MONKEY",
    ] {
        assert!(!is_withheld(OsStr::new(name)), "{name}");
    }
}

#[test]
fn each_variable_that_the_config_names_for_a_secret_is_withheld() {
    let config = littleguy_core::Config::parse(
        "owner = \"m\"\n\
         [[mcp.server]]\nid = \"zerg\"\nurl = \"https://zerg.example/mcp\"\nbearer_env = \"ZERG_MCP\"\n\
         [[mcp.server]]\nid = \"db\"\ncommand = \"db-mcp\"\nenv = [\"MCP_DB\"]\n",
    )
    .unwrap();
    let secrets = config.secret_vars();
    let pair = |name: &str| (OsString::from(name), OsString::from("v"));
    let parent = ["ZERG_MCP", "MCP_DB", "PATH", "HOME", "LANG", "CARGO_HOME"].map(pair);
    let names: Vec<OsString> = child_env(parent, &secrets)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        names,
        ["PATH", "HOME", "LANG", "CARGO_HOME"].map(OsString::from)
    );
    // A name of the config is withheld in any case, as the others are.
    let lower = child_env([pair("zerg_mcp")], &secrets);
    assert_eq!(lower, Vec::new());
}

#[tokio::test]
async fn the_runtime_withholds_each_variable_that_it_is_given() {
    let name = ["CARGO_MANIFEST_DIR", "HOME", "USER"]
        .into_iter()
        .find(|name| std::env::var_os(name).is_some())
        .unwrap();
    let work = tempfile::tempdir().unwrap();
    let settings = config(work.path(), RunLimits::default());
    let shown = format!("echo \"${{{name}-unset}}\"");
    let run = |secrets: Vec<String>| {
        let runtime = crate::sandbox::runtime(
            &settings,
            &secrets,
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        let shown = shown.clone();
        async move {
            runtime
                .run(
                    &SandboxRequest::new("sh", &shown),
                    &CancellationToken::new(),
                )
                .await
                .unwrap()
                .stdout
        }
    };
    assert_ne!(run(Vec::new()).await.trim(), "unset");
    assert_eq!(run(vec![String::from(name)]).await.trim(), "unset");
}

#[cfg(feature = "sealed-keys")]
#[test]
fn each_known_house_key_is_withheld() {
    for name in crate::house_keys::KNOWN {
        assert!(is_withheld(OsStr::new(name)), "{name}");
    }
    assert!(is_withheld(OsStr::new(crate::house_keys::KEY_VAR)));
    assert!(is_withheld(OsStr::new(crate::house_keys::KEY_ID_VAR)));
    assert!(is_withheld(OsStr::new(crate::house_keys::RETIRED_VAR)));
}

#[tokio::test]
async fn the_code_gets_the_environment_of_lg_without_its_secrets() {
    let pair = |name: &str, value: &str| (OsString::from(name), OsString::from(value));
    let parent = vec![
        pair("PATH", "/usr/bin:/bin"),
        pair("HOME", "/home/owner"),
        pair("KEEP_ME", "yes"),
        pair("LG_SECRET_THING", "lg-secret"),
        pair("OPENAI_API_KEY", "sk-openai"),
        pair("ANTHROPIC_API_KEY", "sk-ant"),
        pair("MCP_GITHUB_TOKEN", "ghp-secret"),
        pair("PWD", "/somewhere/else"),
    ];
    let host = Host::new(parent, RunLimits::default());
    let mut request = SandboxRequest::new("sh", "env");
    request
        .env
        .insert(String::from("FROM_CALL"), String::from("1"));
    let out = host.run(&request).await;
    assert!(out.success(), "env failed");
    for secret in ["lg-secret", "sk-openai", "sk-ant", "ghp-secret", "LG_"] {
        assert!(!out.stdout.contains(secret), "the code saw a secret");
    }
    let lines: Vec<&str> = out.stdout.lines().collect();
    for kept in ["KEEP_ME=yes", "HOME=/home/owner", "FROM_CALL=1"] {
        assert!(lines.contains(&kept), "{kept} is missing");
    }
    let pwd = format!("PWD={}", host.work.path().display());
    assert!(lines.contains(&pwd.as_str()), "PWD is not the work folder");
}

#[tokio::test]
async fn the_code_gets_the_path_of_lg_after_the_owner_path() {
    let work = tempfile::tempdir().unwrap();
    let mut settings = config(work.path(), RunLimits::default());
    settings.env.path = vec![PathBuf::from("/opt/owner/bin")];
    let backend = HostBackend::with_env(
        work.path().to_path_buf(),
        std::env::temp_dir(),
        std::env::vars_os(),
        &[],
    );
    let runtime = crate::sandbox::runtime_on(Arc::new(backend), &settings).unwrap();
    let host_path = std::env::var("PATH").unwrap();
    assert_eq!(
        runtime.policy().path_env,
        format!("/opt/owner/bin:{host_path}")
    );
    let out = runtime
        .run(
            &SandboxRequest::new("sh", "echo \"$PATH\""),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.stdout.trim(), format!("/opt/owner/bin:{host_path}"));
}

#[tokio::test]
async fn a_timeout_kills_the_whole_process_group() {
    let host = Host::new(
        std::env::vars_os().collect(),
        RunLimits {
            timeout_secs: Some(1),
            ..RunLimits::default()
        },
    );
    let started = std::time::Instant::now();
    let out = host
        .sh("(sleep 2; echo late > late.txt) & echo $! > child.pid; sleep 30")
        .await;
    assert_eq!(out.status, RunStatus::TimedOut, "{out:?}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "it did not wait"
    );
    let pid = std::fs::read_to_string(host.work.path().join("child.pid")).unwrap();
    assert!(dies(&pid).await, "the background child {pid} still runs");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        !host.work.path().join("late.txt").exists(),
        "the background child wrote after the call"
    );
}

#[tokio::test]
async fn a_background_child_dies_when_the_main_process_exits() {
    let host = Host::plain();
    let out = host
        .sh("(sleep 1; echo late > late.txt) & echo $! > child.pid; echo done")
        .await;
    assert!(out.success(), "{out:?}");
    assert_eq!(out.stdout, "done\n");
    let pid = std::fs::read_to_string(host.work.path().join("child.pid")).unwrap();
    assert!(dies(&pid).await, "the background child {pid} still runs");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!host.work.path().join("late.txt").exists());
}

#[tokio::test]
async fn a_cancel_kills_the_run_and_is_an_error() {
    let host = Host::plain();
    let cancel = CancellationToken::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        later.cancel();
    });
    let out = host
        .runtime
        .run(
            &SandboxRequest::new("sh", "echo $$ > main.pid; sleep 30"),
            &cancel,
        )
        .await;
    assert!(matches!(out, Err(SandboxError::Cancelled)), "{out:?}");
    let pid = std::fs::read_to_string(host.work.path().join("main.pid")).unwrap();
    assert!(dies(&pid).await, "the code {pid} still runs");
}

#[tokio::test]
async fn a_long_or_odd_output_keeps_the_bounds_of_the_plan() {
    let host = Host::new(
        std::env::vars_os().collect(),
        RunLimits {
            output_kib: Some(1),
            ..RunLimits::default()
        },
    );
    let request = SandboxRequest::new(
        "sh",
        "head -c 5000 /dev/zero | tr '\\0' a; printf 'nul\\000byte\\377' >&2; exit 3",
    );
    let plan = host.runtime.policy().plan(&request).unwrap();
    let out = host.run(&request).await;
    assert_eq!(out.status, RunStatus::Exited { code: 3 }, "{out:?}");
    assert!(out.stdout_truncated, "{out:?}");
    assert_eq!(out.stdout_bytes, 5000);
    assert!(!out.stderr.contains('\0'), "{out:?}");
    out.check_bounds(&plan).unwrap();
}

#[tokio::test]
async fn the_outputs_come_from_the_work_dir_once_each() {
    let host = Host::plain();
    std::fs::create_dir(host.work.path().join("sub")).unwrap();
    let mut request = SandboxRequest::new("sh", "echo hi > out.txt; echo there > sub/two.txt");
    request.outputs = vec![
        String::from("out.txt"),
        String::from("sub/two.txt"),
        String::from("missing.txt"),
        String::from("sub"),
    ];
    let plan = host.runtime.policy().plan(&request).unwrap();
    let out = host.run(&request).await;
    assert!(out.success(), "{out:?}");
    out.check_bounds(&plan).unwrap();
    let got: Vec<(&str, &[u8])> = out
        .outputs
        .iter()
        .map(|file| (file.path.as_str(), file.content.as_slice()))
        .collect();
    assert_eq!(
        got,
        [
            ("out.txt", b"hi\n".as_slice()),
            ("sub/two.txt", b"there\n".as_slice())
        ]
    );
    let skipped: Vec<(&str, &str)> = out
        .skipped_outputs
        .iter()
        .map(|skip| (skip.path.as_str(), skip.reason.as_str()))
        .collect();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(skipped[0], ("missing.txt", MISSING_OUTPUT_REASON));
    assert!(out.skipped_outputs[0].is_absent());
    assert_eq!(skipped[1].0, "sub");
}

#[tokio::test]
async fn the_files_of_a_call_sit_beside_the_code_and_leave_with_it() {
    let host = Host::plain();
    let mut request = SandboxRequest::new("sh", "cat \"$(dirname \"$0\")/data.txt\"");
    request.files = vec![autumn_harvest::sandbox::SandboxFile {
        path: String::from("data.txt"),
        text: Some(String::from("from the call")),
        base64: None,
        executable: false,
    }];
    request.stdin = Some(String::from("ignored"));
    let out = host.run(&request).await;
    assert_eq!(out.stdout, "from the call", "{out:?}");
    assert!(
        !host.work.path().join("data.txt").exists(),
        "the files of the call stay out of the work folder"
    );
    assert_eq!(
        std::fs::read_dir(host.scratch.path()).unwrap().count(),
        0,
        "the scratch folder is gone"
    );
}

#[tokio::test]
async fn stdin_reaches_the_code() {
    let host = Host::plain();
    let mut request = SandboxRequest::new("sh", "cat");
    request.stdin = Some(String::from("piped"));
    let out = host.run(&request).await;
    assert_eq!(out.stdout, "piped", "{out:?}");
}

#[tokio::test]
async fn a_missing_runtime_command_is_a_denial() {
    let host = Host::plain();
    let backend = HostBackend::with_env(
        host.work.path().to_path_buf(),
        host.scratch.path().to_path_buf(),
        Vec::new(),
        &[],
    );
    let mut plan = SandboxPolicy::for_development()
        .with_network(NetworkPolicy::Allow)
        .plan(&SandboxRequest::new("sh", "true"))
        .unwrap();
    plan.argv[0] = String::from("/no/such/command");
    let job = SandboxJob {
        run_id: String::from("r-1"),
        entropy: [0; 32],
        plan,
    };
    let out = backend.execute(job, CancellationToken::new()).await;
    assert!(matches!(out, Err(SandboxError::Denied(_))), "{out:?}");
}

#[tokio::test]
async fn a_plan_with_no_network_is_refused() {
    let host = Host::plain();
    let backend = HostBackend::with_env(
        host.work.path().to_path_buf(),
        host.scratch.path().to_path_buf(),
        Vec::new(),
        &[],
    );
    let plan = SandboxPolicy::for_development()
        .plan(&SandboxRequest::new("sh", "true"))
        .unwrap();
    assert_eq!(plan.network, NetworkPolicy::Deny);
    let job = SandboxJob {
        run_id: String::from("r-1"),
        entropy: [0; 32],
        plan,
    };
    let out = backend.execute(job, CancellationToken::new()).await;
    assert!(matches!(out, Err(SandboxError::Config(_))), "{out:?}");
}

#[tokio::test]
async fn the_runtime_of_a_host_config_runs_in_its_work_dir() {
    let work = tempfile::tempdir().unwrap();
    let settings = config(work.path(), RunLimits::default());
    let runtime =
        crate::sandbox::runtime(&settings, &[], &crate::sandbox::ToolchainWatch::default())
            .unwrap();
    assert_eq!(runtime.isolation(), IsolationLevel::Process);
    assert_eq!(runtime.policy().network, NetworkPolicy::Allow);
    let out = runtime
        .run(
            &SandboxRequest::new("sh", "pwd -P"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        out.stdout.trim(),
        work.path().canonicalize().unwrap().to_str().unwrap()
    );
    let missing = config(&work.path().join("nope"), RunLimits::default());
    let error = crate::sandbox::runtime(&missing, &[], &crate::sandbox::ToolchainWatch::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("not a folder"), "{error}");
}

#[test]
fn the_host_dir_is_the_work_dir_or_the_current_dir() {
    let work = tempfile::tempdir().unwrap();
    let set = config(work.path(), RunLimits::default());
    assert_eq!(
        crate::sandbox::host_dir(Some(&set)),
        Some(work.path().to_path_buf())
    );
    let unset = SandboxConfig {
        backend: Kind::Host { work_dir: None },
        ..set.clone()
    };
    assert_eq!(
        crate::sandbox::host_dir(Some(&unset)),
        std::env::current_dir().ok()
    );
    let process = SandboxConfig {
        backend: Kind::Process,
        ..set
    };
    assert_eq!(crate::sandbox::host_dir(Some(&process)), None);
    assert_eq!(crate::sandbox::host_dir(None), None);
}

#[cfg(feature = "jobs")]
#[tokio::test]
async fn a_job_runs_on_the_host_in_the_work_folder_with_the_job_clock() {
    // An agent on a Sprite could not run `cargo test` in a checkout: one
    // call ends after its clock, and its process group dies with it (ADR
    // `jobs-run-on-the-host`).
    let work = tempfile::tempdir().unwrap();
    let settings = config(work.path(), RunLimits::default());
    let calls = crate::sandbox::runtime(&settings, &[], &crate::sandbox::ToolchainWatch::default())
        .unwrap();
    // `HOME` stands in for a secret that the config names.
    let jobs = crate::sandbox::job_runtime(
        &settings,
        &[String::from("HOME")],
        &RunLimits::default(),
        1,
        &crate::sandbox::ToolchainWatch::default(),
    )
    .unwrap();
    let clock = jobs.policy().max_limits.wall_clock_ms;
    assert_eq!(clock, crate::sandbox::JOB_LIMITS.wall_clock_ms);
    assert!(clock > calls.policy().max_limits.wall_clock_ms);
    let out = jobs
        .run(
            &SandboxRequest::new(
                "sh",
                "mkdir -p target && echo built > target/mark && pwd -P && echo ${HOME-hidden}",
            ),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.status, RunStatus::Exited { code: 0 }, "{out:?}");
    let work_dir = work.path().canonicalize().unwrap();
    assert_eq!(
        out.stdout,
        format!("{}\nhidden\n", work_dir.display()),
        "{out:?}"
    );
    // The build output stays in the work folder for the next job.
    let kept = std::fs::read_to_string(work.path().join("target/mark")).unwrap();
    assert_eq!(kept, "built\n");
}

#[tokio::test]
async fn close_kills_each_call_that_runs_removes_its_scratch_and_refuses_the_next() {
    // A list of its own, so the close reaches no other test.
    let live: &'static Live = Box::leak(Box::new(Live::new()));
    let work = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let backend = HostBackend::with_env(
        work.path().to_path_buf(),
        scratch.path().to_path_buf(),
        std::env::vars_os(),
        &[],
    )
    .on(live);
    let runtime = crate::sandbox::runtime_on(
        Arc::new(backend),
        &config(work.path(), RunLimits::default()),
    )
    .unwrap();
    let running = Arc::clone(&runtime);
    let call = tokio::spawn(async move {
        running
            .run(
                &SandboxRequest::new(
                    "sh",
                    "(sleep 30) & echo $! > child.pid; echo $$ > main.pid; sleep 30",
                ),
                &CancellationToken::new(),
            )
            .await
    });
    let pids = [work.path().join("main.pid"), work.path().join("child.pid")];
    let started = std::time::Instant::now();
    while !pids.iter().all(|pid| pid.exists()) {
        assert!(started.elapsed() < Duration::from_secs(10), "no call ran");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 1);
    live.close();
    // The scratch folder goes at once, not when the call returns.
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    let out = tokio::time::timeout(Duration::from_secs(10), call)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!out.success(), "{out:?}");
    for pid in &pids {
        let pid = std::fs::read_to_string(pid).unwrap();
        assert!(dies(&pid).await, "the process {pid} still runs");
    }
    // No call starts after the close.
    let next = runtime
        .run(
            &SandboxRequest::new("sh", "echo late > late.txt"),
            &CancellationToken::new(),
        )
        .await;
    assert!(matches!(next, Err(SandboxError::Cancelled)), "{next:?}");
    assert!(!work.path().join("late.txt").exists());
}

/// Issue #391: a cut inside a character goes back to the start of that
/// character. It does not panic.
#[test]
fn a_long_reason_is_cut_on_a_character_boundary() {
    // "é" is 2 bytes. The limit falls inside the last "é".
    let reason = format!("{}é", "a".repeat(MAX_SKIP_REASON_BYTES - 1));
    let cut = cut_reason(reason);
    assert_eq!(cut, "a".repeat(MAX_SKIP_REASON_BYTES - 1));
}

#[test]
fn a_long_reason_keeps_each_whole_character_that_fits() {
    // "€" is 3 bytes. 85 of them fill 255 bytes. The 86th ends past the
    // limit.
    let cut = cut_reason("€".repeat(100));
    assert_eq!(cut, "€".repeat(85));
    assert!(cut.len() <= MAX_SKIP_REASON_BYTES);
}

#[test]
fn a_reason_in_the_limit_stays_whole_and_a_longer_one_fits() {
    assert_eq!(
        cut_reason(String::from("the path is gone")),
        "the path is gone"
    );
    let full = "a".repeat(MAX_SKIP_REASON_BYTES);
    assert_eq!(cut_reason(full.clone()), full);
    assert_eq!(cut_reason("a".repeat(MAX_SKIP_REASON_BYTES + 1)), full);
}
