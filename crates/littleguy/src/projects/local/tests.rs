//! Code in a checkout, on the real backend of this system.

use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::{RunId, Tool, ToolContext};
use littleguy_core::Config;
use serde_json::{Value, json};

use super::LocalCode;
use crate::projects::code::{Place as _, ProjectCode};
#[cfg(feature = "host-code")]
use crate::projects::tests::rig_with;
use crate::projects::tests::{Rig, rig_in};
use crate::sandbox::ToolchainWatch;
use crate::sandbox::checkout::Checkouts;

/// `[sandbox]` of a laptop, with `more` keys.
fn sandbox(text: &str) -> Checkouts {
    let config = Config::parse(&format!("owner = \"mark\"\n[sandbox]\n{text}")).unwrap();
    Checkouts::new(
        config.sandbox.as_ref().unwrap(),
        vec![String::from("LG_TEST_SECRET")],
        &ToolchainWatch::default(),
    )
    .unwrap()
}

/// The host backend: it runs on Linux and macOS, as any user.
#[cfg(feature = "host-code")]
const HOST: &str = "backend = \"host\"\nnetwork = true\n";

/// `run_code` of the projects of `rig` in `checkouts`.
fn code(rig: &Rig, checkouts: Checkouts) -> ProjectCode {
    let place = LocalCode::new(Arc::clone(&rig.projects), checkouts);
    ProjectCode::new(None, Arc::clone(&rig.projects), vec![Box::new(place)])
}

async fn run(tool: &ProjectCode, script: &str) -> Value {
    run_as(tool, "bash", script).await
}

async fn run_as(tool: &ProjectCode, runtime: &str, script: &str) -> Value {
    let input = json!({"project": "app", "runtime": runtime, "code": script});
    tool.execute(input, &ctx()).await.unwrap()
}

/// Python and Node find the modules of the checkout. A system without one of
/// them skips it.
async fn imports_from_the_checkout(tool: &ProjectCode) {
    let files = "echo 'N = 7' > near.py; echo 'module.exports = 8' > near.js; \
                 echo 'export default 9' > near.mjs; mkdir -p node_modules/dep; \
                 echo 'module.exports = 10' > node_modules/dep/index.js";
    run(tool, files).await;
    // One run of this test shows each runtime that fails.
    let mut wrong = Vec::new();
    for (runtime, code, says) in [
        (
            "python3",
            "import near, sys\nprint(near.N, sys.stdin.read())",
            "7 \n",
        ),
        (
            "node",
            "console.log(require('./near.js'), require('dep'))",
            "8 10\n",
        ),
        ("node", "import n from './near.mjs'\nconsole.log(n)", "9\n"),
    ] {
        if run(tool, &format!("command -v {runtime}")).await["exit_code"] != 0 {
            continue;
        }
        let ran = run_as(tool, runtime, code).await;
        if ran["stdout"] != says {
            wrong.push(format!("{code}: {ran}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    run(tool, "rm -r near.* node_modules").await;
}

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), String::from("c"))
}

#[cfg(feature = "host-code")]
async fn refused(tool: &ProjectCode, input: Value) -> String {
    let error = tool.execute(input, &ctx()).await.unwrap_err();
    assert_eq!(
        error.kind(),
        autumn_harvest_agent::ErrorKind::Refused,
        "{error}"
    );
    error.to_string()
}

/// A rig in `/var/tmp`. A private root has a `/tmp` of its own, so it cannot
/// bind a checkout in `/tmp`.
fn rig() -> Rig {
    let temp = tempfile::tempdir_in("/var/tmp").unwrap();
    rig_in(temp, false, &[("run.sh", "echo ran\n")], |c| c, |p| p)
}

/// What each backend must do: run in the checkout, keep its changes, show
/// them to the project tools, and leave the code file out.
async fn works_in_the_checkout(rig: &Rig, tool: &ProjectCode) {
    rig.ok("project_sync", json!({"project": "app"})).await;
    let ran = run(
        tool,
        "sh run.sh; echo new > made.txt; echo oops >&2; exit 3",
    )
    .await;
    assert_eq!(ran["stdout"], "ran\n", "{ran}");
    assert_eq!(ran["stderr"], "oops\n", "{ran}");
    assert_eq!(ran["exit_code"], 3, "{ran}");
    assert_eq!(ran["timed_out"], false, "{ran}");
    // The next call sees the file, and the checkout holds no code file.
    let ran = run(tool, "cat made.txt; ls").await;
    assert_eq!(
        ran["stdout"], "new\nmade.txt\nrun.sh\nsrc\n",
        "the work folder is the checkout: {ran}"
    );
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert!(status.to_string().contains("made.txt"), "{status}");
    imports_from_the_checkout(tool).await;
    // The branch takes what the code wrote.
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "made", "message": "Add a file"}),
        )
        .await;
    assert!(pushed.to_string().contains("made.txt"), "{pushed}");
    assert_eq!(rig.remote_file("lg/mark/made", "made.txt"), "new\n");
}

#[cfg(feature = "host-code")]
#[tokio::test]
async fn code_runs_in_the_checkout_on_the_host_backend() {
    let rig = rig();
    works_in_the_checkout(&rig, &code(&rig, sandbox(HOST))).await;
}

#[cfg(feature = "host-code")]
#[tokio::test]
async fn a_run_needs_a_checkout_a_runtime_and_a_bounded_time() {
    let rig = rig();
    let limits = "[sandbox.limits.max]\ntimeout_secs = 20\n";
    let tool = code(&rig, sandbox(&format!("{HOST}{limits}")));
    let ask = |more: Value| {
        let mut input = json!({"project": "app", "runtime": "bash", "code": "true"});
        for (key, value) in more.as_object().unwrap() {
            input[key] = value.clone();
        }
        input
    };
    let why = refused(&tool, ask(json!({}))).await;
    assert!(why.contains("project_sync"), "{why}");
    rig.ok("project_sync", json!({"project": "app"})).await;
    for (more, says) in [
        (json!({"timeout_secs": 21}), "1 to 20"),
        (json!({"timeout_secs": 0}), "1 to 20"),
        (json!({"runtime": "ruby"}), "ruby"),
        (
            json!({"files": [{"path": "a"}]}),
            "`files` does not go to a checkout",
        ),
        (json!({"project": "web"}), "`web` is not a project"),
        (json!({"project": null}), "name `project`"),
    ] {
        let why = refused(&tool, ask(more.clone())).await;
        assert!(why.contains(says), "{more}: {why}");
    }
    let slow = ask(json!({"code": "sleep 30", "timeout_secs": 1}));
    let ran = tool.execute(slow, &ctx()).await.unwrap();
    assert_eq!(ran["timed_out"], true, "{ran}");
    assert_eq!(ran["exit_code"], Value::Null, "{ran}");
    assert_eq!(
        tool.input_schema()["properties"]["timeout_secs"]["maximum"],
        20
    );
}

#[cfg(feature = "host-code")]
#[tokio::test]
async fn a_run_that_no_person_watches_needs_the_switch_of_the_project() {
    for on in [false, true] {
        let rig = rig_with(
            on,
            &[],
            |c| c,
            |projects| projects.with_attended(Arc::default()),
        );
        // The sync needs the switch too, so a watched rig makes the checkout.
        let tool = code(&rig, sandbox(HOST));
        let input = json!({"project": "app", "runtime": "bash", "code": "true"});
        let why = refused(&tool, input).await;
        assert_eq!(why.contains("unattended = true"), !on, "{why}");
        assert_eq!(why.contains("project_sync"), on, "{why}");
    }
}

// The code of an isolated run cannot reach the git folder or the other files
// of the folder of the projects.
async fn sees_only_the_checkout(rig: &Rig, tool: &ProjectCode) {
    let git = rig.dir.join(".git/app/HEAD");
    assert!(git.is_file());
    std::fs::write(rig.dir.join("private.txt"), "private\n").unwrap();
    let reach = |path: &Path| {
        format!(
            "cat {0} 2>/dev/null; echo x 2>/dev/null > {0}; true",
            path.display()
        )
    };
    for path in [git.clone(), rig.dir.join("private.txt")] {
        let before = std::fs::read_to_string(&path).unwrap();
        let ran = run(tool, &reach(&path)).await;
        assert_eq!(ran["stdout"], "", "{}: {ran}", path.display());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
}

#[cfg(all(feature = "host-code", target_os = "macos"))]
#[tokio::test]
async fn seatbelt_runs_code_in_the_checkout_and_nowhere_else() {
    let rig = rig();
    let work = tempfile::tempdir().unwrap();
    // The README names these for the tools of Homebrew.
    let tools: Vec<&str> = ["/opt/homebrew", "/usr/local"]
        .into_iter()
        .filter(|dir| Path::new(dir).is_dir())
        .collect();
    let text = format!(
        "backend = \"seatbelt\"\nwork_dir = \"{}\"\napprove = \"local\"\n\
         read_only = {tools:?}\n",
        work.path().display()
    );
    let tool = code(&rig, sandbox(&text));
    works_in_the_checkout(&rig, &tool).await;
    sees_only_the_checkout(&rig, &tool).await;
}

// CI runs as a plain user. A root `lg` is refused, which has its own test.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_process_backend_runs_code_in_the_checkout_and_nowhere_else() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let rig = rig();
    let tool = code(
        &rig,
        sandbox("backend = \"process\"\nfiles = \"private\"\n"),
    );
    works_in_the_checkout(&rig, &tool).await;
    sees_only_the_checkout(&rig, &tool).await;
}

#[test]
fn the_tool_says_what_a_run_may_reach() {
    let rig = rig();
    if cfg!(target_os = "linux") && rustix::process::geteuid().is_root() {
        return;
    }
    let text = if cfg!(target_os = "linux") {
        "backend = \"process\"\nfiles = \"private\"\n"
    } else {
        "backend = \"seatbelt\"\nwork_dir = \"/work\"\n"
    };
    let place = LocalCode::new(Arc::clone(&rig.projects), sandbox(text));
    let told = place.told(&["app"]);
    assert!(
        told.contains("(app)") && told.contains("no network"),
        "{told}"
    );
}
