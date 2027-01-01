use std::sync::Mutex;

use autumn_harvest::sandbox::runtime::BoxFuture as RunFuture;
use autumn_harvest::sandbox::{
    IsolationLevel, MISSING_OUTPUT_REASON, OutputFile, RunStatus, SandboxBackend, SandboxError,
    SandboxJob, SandboxOutcome, SandboxRuntime, SkippedOutput,
};
use autumn_harvest_agent::{ErrorKind, RunId};
use tokio_util::sync::CancellationToken;

use super::*;

/// A backend whose code is a list of `write <path> <text>` and
/// `delete <path>` lines. It prints the path of each input file.
#[derive(Debug, Default)]
struct Lines {
    runs: Mutex<usize>,
}

impl SandboxBackend for Lines {
    fn isolation(&self) -> IsolationLevel {
        IsolationLevel::Process
    }

    fn supports_network(&self) -> bool {
        false
    }

    fn execute(
        &self,
        job: SandboxJob,
        _cancel: CancellationToken,
    ) -> RunFuture<'_, Result<SandboxOutcome, SandboxError>> {
        *self.runs.lock().unwrap() += 1;
        let mut disk: BTreeMap<String, Vec<u8>> = job.plan.files[1..]
            .iter()
            .map(|file| (file.path.clone(), file.content.clone()))
            .collect();
        let stdout = disk.keys().cloned().collect::<Vec<_>>().join("\n");
        for line in String::from_utf8_lossy(&job.plan.files[0].content).lines() {
            match line.splitn(3, ' ').collect::<Vec<_>>()[..] {
                ["write", path, text] => {
                    disk.insert(path.to_owned(), text.as_bytes().to_vec());
                }
                ["delete", path] => {
                    disk.remove(path);
                }
                _ => {}
            }
        }
        let mut outputs = Vec::new();
        let mut skipped_outputs = Vec::new();
        for path in job.plan.outputs {
            match disk.remove(&path) {
                Some(content) => outputs.push(OutputFile { path, content }),
                None => skipped_outputs.push(SkippedOutput {
                    path,
                    reason: MISSING_OUTPUT_REASON.to_owned(),
                }),
            }
        }
        Box::pin(async move {
            Ok(SandboxOutcome {
                status: RunStatus::Exited { code: 0 },
                stdout_bytes: stdout.len() as u64,
                stdout,
                stderr: String::new(),
                stderr_bytes: 0,
                stdout_truncated: false,
                stderr_truncated: false,
                outputs,
                skipped_outputs,
                duration_ms: 1,
                isolation: IsolationLevel::Process,
                image: None,
            })
        })
    }
}

struct Rig {
    backend: Arc<Lines>,
    tool: Arc<dyn Tool>,
    workspace: WorkspaceHandle,
}

/// A rig whose workspace holds `count` notes, `notes/0.md` and on.
fn rig(count: usize) -> Rig {
    let backend = Arc::new(Lines::default());
    let runtime = SandboxRuntime::new(
        Arc::clone(&backend) as Arc<dyn SandboxBackend>,
        SandboxPolicy::for_development(),
    )
    .unwrap();
    let mut workspace = Workspace::default();
    for n in 0..count {
        workspace
            .write(&format!("notes/{n}.md"), format!("note {n}"))
            .unwrap();
    }
    Rig {
        backend,
        tool: WorkFiles::new(Arc::new(runtime)).shared(),
        workspace: WorkspaceHandle::new(workspace),
    }
}

impl Rig {
    async fn call(&self, code: &str, more: Value) -> Result<Value, AgentError> {
        let mut input = json!({"runtime": "sh", "code": code});
        input
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let mut ctx = ToolContext::new(RunId::new("r"), "c-1");
        ctx.workspace = Some(self.workspace.clone());
        self.tool.execute(input, &ctx).await
    }

    fn text(&self, path: &str) -> Option<String> {
        self.workspace
            .with(|workspace| workspace.read_text(path).map(str::to_owned))
    }

    fn count(&self) -> usize {
        self.workspace.with(|workspace| workspace.files().len())
    }

    fn runs(&self) -> usize {
        *self.backend.runs.lock().unwrap()
    }
}

#[tokio::test]
async fn a_small_workspace_goes_whole_and_its_changes_come_back() {
    let rig = rig(3);
    let view = rig
        .call("write notes/0.md new\ndelete notes/1.md", json!({}))
        .await
        .unwrap();
    assert_eq!(view["stdout"], "notes/0.md\nnotes/1.md\nnotes/2.md");
    assert!(view["note"].is_null(), "{view}");
    assert_eq!(rig.text("notes/0.md").as_deref(), Some("new"));
    assert_eq!(rig.text("notes/1.md"), None);
    assert_eq!(rig.text("notes/2.md").as_deref(), Some("note 2"));
}

/// Regression: 835 workspace files made each `run_code` call fail with "836
/// files exceed the limit of 64", even code that read no file.
#[tokio::test]
async fn code_runs_when_the_workspace_outgrew_the_sandbox() {
    let rig = rig(835);
    let view = rig.call("nothing", json!({})).await.unwrap();
    assert_eq!(view["stdout"], "");
    let note = view["note"].as_str().unwrap();
    for part in [
        "835 files",
        "836 files exceed the limit of 64",
        "`workspace`",
    ] {
        assert!(note.contains(part), "{part}: {note}");
    }
    assert_eq!(rig.count(), 835);
}

/// Each workspace file is an output too, and a call takes 16 outputs. So
/// the calls broke long before the limit of 64 files.
#[tokio::test]
async fn the_limit_of_the_outputs_counts_too() {
    let rig16 = rig(16);
    assert!(rig16.call("x", json!({})).await.unwrap()["note"].is_null());
    let rig17 = rig(17);
    let view = rig17.call("x", json!({})).await.unwrap();
    let note = view["note"].as_str().unwrap();
    assert!(note.contains("at most 16"), "{note}");
}

#[tokio::test]
async fn the_limit_of_the_bytes_counts_too() {
    let rig = rig(1);
    rig.workspace
        .with(|workspace| workspace.write("big.bin", vec![0; 2 << 20]))
        .unwrap();
    let view = rig.call("x", json!({})).await.unwrap();
    assert!(view["note"].as_str().unwrap().contains("bytes"), "{view}");
    let view = rig
        .call("x", json!({"workspace": ["notes"]}))
        .await
        .unwrap();
    assert_eq!(view["stdout"], "notes/0.md");
}

#[tokio::test]
async fn a_call_brings_the_files_and_folders_that_it_names() {
    let rig = rig(835);
    rig.workspace
        .with(|workspace| {
            workspace.write("data/a.csv", "1")?;
            workspace.write("data/b.csv", "2")?;
            workspace.write("database.md", "3")
        })
        .unwrap();
    let view = rig
        .call(
            "write notes/7.md new\ndelete data/a.csv",
            json!({"workspace": ["./data/", "notes/7.md"]}),
        )
        .await
        .unwrap();
    assert_eq!(view["stdout"], "data/a.csv\ndata/b.csv\nnotes/7.md");
    assert!(view["note"].is_null(), "{view}");
    assert_eq!(rig.text("notes/7.md").as_deref(), Some("new"));
    assert_eq!(rig.text("data/a.csv"), None);
    // The files that stayed behind are still there.
    assert_eq!(rig.count(), 837);
}

#[tokio::test]
async fn an_empty_list_brings_no_file_and_no_note() {
    let rig = rig(3);
    let view = rig.call("x", json!({"workspace": []})).await.unwrap();
    assert_eq!(view["stdout"], "");
    assert!(view["note"].is_null(), "{view}");
    assert_eq!(rig.count(), 3);
}

#[tokio::test]
async fn an_output_lands_in_the_workspace_and_keeps_the_flag_of_the_old_file() {
    let rig = rig(20);
    rig.workspace
        .with(|workspace| {
            workspace.write_file(
                "run.sh",
                WorkspaceFile {
                    data: b"old".to_vec(),
                    executable: true,
                },
            )
        })
        .unwrap();
    // `gone` is an output that the code never wrote. `notes/3.md` stayed
    // behind, so its absence is no delete.
    rig.call(
        "write run.sh new\nwrite out.txt made",
        json!({"outputs": ["run.sh", "out.txt", "gone", "notes/3.md"]}),
    )
    .await
    .unwrap();
    assert_eq!(rig.text("out.txt").as_deref(), Some("made"));
    assert_eq!(rig.text("notes/3.md").as_deref(), Some("note 3"));
    let run = rig
        .workspace
        .with(|workspace| workspace.get("run.sh").cloned());
    let run = run.unwrap();
    assert_eq!(run.data, b"new");
    assert!(run.executable);
}

#[tokio::test]
async fn a_call_that_cannot_work_is_refused_and_runs_nothing() {
    let rig = rig(835);
    for (more, why) in [
        (json!({"workspace": ["notes"]}), "do not fit"),
        (json!({"workspace": ["note"]}), "no file or folder `note`"),
        (json!({"workspace": "notes/1.md"}), "must be a list"),
        (json!({"nope": 1}), "not a valid request"),
        (json!({"runtime": "cobol"}), "cobol"),
    ] {
        let error = rig.call("x", more.clone()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{more}");
        assert!(error.message().contains(why), "{more}: {error}");
    }
    assert_eq!(rig.runs(), 0);
    assert_eq!(rig.count(), 835);
}

#[test]
fn the_tool_says_how_to_bring_files_and_keeps_what_the_engine_tool_declares() {
    let rig = rig(0);
    assert_eq!(rig.tool.name(), crate::sandbox::TOOL);
    assert_eq!(rig.tool.input_schema()["properties"][KEY], schema());
    let text = rig.tool.description();
    assert!(text.contains("at most 16 workspace files"), "{text}");
    assert!(text.contains("1024 KiB"), "{text}");
    assert!(rig.tool.uses_workspace());
    assert_eq!(rig.tool.effect(), ToolEffect::Write);
    assert_eq!(rig.tool.reversibility(), Reversibility::Irreversible);
    assert!(!rig.tool.idempotent());
    assert!(!rig.tool.retriable());
}
