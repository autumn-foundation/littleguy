use std::sync::Mutex;

use autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT;
use autumn_harvest_agent::{ErrorKind, FnTool, RunId, ToolEffect};

use littleguy_core::reflex_verdict::Switch;
use littleguy_stores::SqliteStores;
use littleguy_stores::reflex_log::SETTLE_MS;

use super::super::index::{MOST_BYTES, TOOL};
use super::*;
use crate::guard::Untrusted;

/// A fake index: it answers each handle with a value, and keeps the calls.
#[derive(Clone, Default)]
struct Fake {
    answers: Vec<(&'static str, Value)>,
    calls: Arc<Mutex<Vec<Value>>>,
    delay: Duration,
    /// How many of the first calls get the delay.
    slow: usize,
}

impl Fake {
    fn tool(&self, effect: ToolEffect) -> Arc<dyn Tool> {
        let fake = self.clone();
        FnTool::new(TOOL, "The index.", json!({}), move |input: Value| {
            let fake = fake.clone();
            async move {
                let seen = {
                    let mut calls = fake.calls.lock().unwrap();
                    calls.push(input.clone());
                    calls.len()
                };
                if seen <= fake.slow {
                    tokio::time::sleep(fake.delay).await;
                }
                let answer = fake
                    .answers
                    .iter()
                    .find(|(handle, _)| input["handle"] == *handle)
                    .map_or_else(no_match, |(_, answer)| answer.clone());
                // The MCP client gives the answer as a text.
                Ok(Value::String(answer.to_string()))
            }
        })
        .effect(effect)
        .shared()
    }

    fn handles(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call["handle"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn no_match() -> Value {
    json!({"ok": false, "error": {"code": "no_match"}})
}

fn suggestion(id: &str, name: &str) -> Value {
    json!({"record_id": id, "name": name, "repo_relative_path": "src/gate.rs",
           "file_span_handle": "src/gate.rs:295-305"})
}

fn suggests(rows: &[Value]) -> Value {
    json!({"ok": false, "error": {"code": "no_match", "suggestions": rows,
           "suggestions_total": rows.len()}})
}

fn row(id: &str, name: &str, line: u64) -> Value {
    json!({"record_id": id, "name": name, "repo_relative_path": "src/gate.rs",
           "span": {"start_line": line, "end_line": line + 9}})
}

/// The shape of a `blast_radius` answer of egregore.
fn radius(name: &str) -> Value {
    json!({
        "ok": true,
        "anchors": [row("a", name, 295)],
        "code": {
            "direct_callers": [row("c", "gate::choose", 210), row("t", "gate::tests::picks", 447)],
            "construction_sites": [],
        },
        "tests": {"covering": [row("t", "gate::tests::picks", 447)], "untested_symbols": []},
        "counts": {"tests": 11, "possible_callers": 2, "agent_failures": 1, "runtime_failures": 0},
    })
}

/// An index that knows `gate::pick`, with the full name behind the bare one.
fn knows_pick() -> Fake {
    Fake {
        answers: vec![
            (
                "route_gate",
                suggests(&[suggestion("id-1", "gate::route_gate")]),
            ),
            ("id-1", radius("gate::route_gate")),
        ],
        ..Fake::default()
    }
}

/// `run_code` that answers after `takes`, or fails.
fn code(takes: Duration, fails: bool) -> Arc<dyn Tool> {
    FnTool::new("run_code", "Runs.", json!({}), move |_| async move {
        tokio::time::sleep(takes).await;
        if fails {
            return Err(AgentError::new(ErrorKind::Tool, "broken"));
        }
        Ok(json!({"exit_code": 0, "stdout": "src/gate.rs:295:fn"}))
    })
    .effect(ToolEffect::External)
    .label(UNTRUSTED_INPUT)
    .shared()
}

struct Rig {
    tool: Arc<dyn Tool>,
    mark: Arc<Untrusted>,
}

fn rig_with(fake: &Fake, inner: Arc<dyn Tool>) -> Rig {
    measured_rig(fake, inner, Measure::new(None))
}

fn measured_rig(fake: &Fake, inner: Arc<dyn Tool>, measure: Measure) -> Rig {
    let mark = Arc::new(Untrusted::default());
    let index = Index::of(&[fake.tool(ToolEffect::ReadOnly)], &mark).unwrap();
    let projects = Arc::clone(&crate::projects::tests::rig(false).projects);
    Rig {
        tool: Reflexed::wrap(inner, projects, Arc::new(index), measure),
        mark,
    }
}

fn rig(fake: &Fake) -> Rig {
    rig_with(fake, code(Duration::ZERO, false))
}

impl Rig {
    async fn run(&self, run: &str, script: &str) -> Result<Value, AgentError> {
        let ctx = ToolContext::new(RunId::new(run), "c1");
        let input = json!({"project": "app", "runtime": "bash", "code": script});
        self.tool.execute(input, &ctx).await
    }

    /// The text that the reflex added, if any.
    async fn added(&self, run: &str, script: &str) -> Option<String> {
        let result = self.run(run, script).await.unwrap();
        assert_eq!(result["stdout"], "src/gate.rs:295:fn", "the search stays");
        result[REFLEX_KEY][0]["text"].as_str().map(str::to_owned)
    }
}

#[tokio::test]
async fn a_search_for_a_symbol_gets_what_the_index_knows() {
    let fake = knows_pick();
    let rig = rig(&fake);
    let text = rig
        .added("r1", "grep -rn 'fn route_gate' src")
        .await
        .unwrap();
    for part in [
        "`gate::route_gate` is at src/gate.rs:295.",
        "Called by: `gate::choose` (src/gate.rs:210).",
        "2 more may call it, by name only.",
        "Tests that reach it: `gate::tests::picks` and 10 more.",
        "Recorded failures near it: 1.",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    assert_eq!(fake.handles(), ["route_gate", "id-1"]);
    let calls = fake.calls.lock().unwrap().clone();
    let repo = crate::projects::tests::rig(false).projects.config.projects[0]
        .repo
        .clone();
    assert!(calls.iter().all(|call| call["repo"] == repo.as_str()));
    assert!(rig.mark.seen(), "the answer is outside text");
}

#[tokio::test]
async fn a_result_with_an_answer_keeps_the_mark_in_the_next_op() {
    let fake = knows_pick();
    let rig = rig(&fake);
    let result = rig.run("r1", "rg route_gate").await.unwrap();
    let told = |content: String| autumn_harvest_agent::ChatMessage {
        role: autumn_harvest_agent::ChatRole::Tool,
        content: vec![autumn_harvest_agent::ContentPart::ToolResult {
            tool_call_id: String::from("c1"),
            content,
        }],
    };
    rig.mark.reset(&[told(result.to_string())]);
    assert!(rig.mark.seen());
    // A script that prints the key gives an escaped text, not the key.
    let printed = json!({ "stdout": json!({ REFLEX_KEY: 1 }).to_string() });
    rig.mark.reset(&[told(printed.to_string())]);
    assert!(!rig.mark.seen());
}

#[tokio::test]
async fn a_run_gets_one_answer_about_a_name() {
    let fake = knows_pick();
    let rig = rig(&fake);
    assert!(rig.added("r1", "rg route_gate").await.is_some());
    assert!(rig.added("r1", "rg route_gate src").await.is_none());
    assert_eq!(fake.handles().len(), 2, "the second search asks nothing");
    assert!(rig.added("r2", "rg route_gate").await.is_some());
}

/// A held op asks the index, so it waits as the others do. But it gets no
/// text and no mark, and the log counts it in its own arm.
#[tokio::test]
async fn a_held_op_gets_nothing_and_counts_apart() {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let fake = knows_pick();
    let rig = measured_rig(
        &fake,
        code(Duration::ZERO, false),
        Measure::new(Some(Arc::clone(&stores))),
    );
    let (shown, back) = super::super::measure::tests::runs("index", 1, 1);
    let texts = |run: &str| {
        stores
            .reflex_in_run(INDEX.name, INDEX.version, run, 0)
            .unwrap()
            .1
            .own
    };

    assert!(rig.added(&back[0], "rg route_gate").await.is_none());
    assert_eq!(fake.handles().len(), 2, "it asked");
    assert!(!rig.mark.seen(), "no outside text reached the assistant");
    assert_eq!(texts(&back[0]), 1);

    // A name that the index does not know holds nothing back.
    assert!(rig.added("r-other", "rg unknown_name").await.is_none());
    assert_eq!(texts("r-other"), 0);

    let text = rig.added(&shown[0], "rg route_gate").await.unwrap();
    assert!(rig.mark.seen());
    // The second search for a name comes after the text of the first one.
    rig.added(&shown[0], "rg route_gate src").await;
    let settled = jiff::Timestamp::now().as_millisecond() + SETTLE_MS;
    let standing = stores
        .reflex_standing(INDEX.name, INDEX.version, settled)
        .unwrap();
    assert_eq!(standing.chars, text.chars().count() as u64);
    assert_eq!((standing.arms.shown, standing.arms.shown_did), (1, 0));
    assert_eq!((standing.arms.held, standing.arms.held_did), (1, 1));
}

#[tokio::test]
async fn a_reflex_that_is_off_asks_nothing() {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    stores.set_reflex(INDEX.name, Switch::Off).unwrap();
    let fake = knows_pick();
    let measure = Measure::new(Some(stores));
    let rig = measured_rig(&fake, code(Duration::ZERO, false), measure);
    assert!(rig.added("r1", "rg route_gate").await.is_none());
    assert_eq!(fake.handles(), [""; 0]);
}

#[tokio::test]
async fn a_search_with_nothing_to_ask_stays_as_it_is() {
    let fake = knows_pick();
    let rig = rig(&fake);
    for script in [
        "rg 'connection refused'",
        "cargo test | grep route_gate",
        "grep route_gate /tmp/out.log",
        "ls",
    ] {
        assert!(rig.added("r1", script).await.is_none(), "{script}");
    }
    assert_eq!(fake.handles(), [""; 0]);
    assert!(!rig.mark.seen());
    // Python code, no project and an unknown project ask nothing either.
    let ctx = ToolContext::new(RunId::new("r1"), "c1");
    for input in [
        json!({"project": "app", "runtime": "python3", "code": "rg route_gate"}),
        json!({"runtime": "bash", "code": "rg route_gate"}),
        json!({"project": "gone", "runtime": "bash", "code": "rg route_gate"}),
        json!({}),
    ] {
        let result = rig.tool.execute(input, &ctx).await.unwrap();
        assert!(result.get(REFLEX_KEY).is_none());
    }
    assert_eq!(fake.handles(), [""; 0]);
}

#[tokio::test]
async fn a_name_that_the_index_does_not_know_adds_nothing() {
    let fake = knows_pick();
    let rig = rig(&fake);
    assert!(rig.added("r1", "rg not_there").await.is_none());
    assert!(!rig.mark.seen());
    assert!(rig.added("r1", "rg not_there").await.is_none());
    assert_eq!(fake.handles(), ["not_there"], "the run asked once");
}

#[tokio::test]
async fn a_name_with_several_owners_gets_their_list() {
    let fake = Fake {
        answers: vec![(
            "pick_one",
            suggests(&[
                suggestion("x", "a::pick_one"),
                suggestion("y", "b::pick_one"),
            ]),
        )],
        ..Fake::default()
    };
    let text = rig(&fake).added("r1", "rg pick_one").await.unwrap();
    assert!(text.contains("2 symbols are named `pick_one`"), "{text}");
    assert!(
        text.contains("`b::pick_one` at src/gate.rs:295-305"),
        "{text}"
    );
}

#[tokio::test]
async fn a_path_picks_its_owner() {
    let fake = Fake {
        answers: vec![
            (
                "pick",
                suggests(&[
                    suggestion("x", "gate::pick"),
                    suggestion("y", "build_gate::pick"),
                ]),
            ),
            ("x", radius("gate::pick")),
        ],
        ..Fake::default()
    };
    let text = rig(&fake).added("r1", "rg gate::pick").await.unwrap();
    assert!(text.contains("`gate::pick` is at"), "{text}");
    assert_eq!(fake.handles(), ["gate::pick", "pick", "x"]);
}

#[tokio::test(start_paused = true)]
async fn a_slow_index_costs_a_short_wait_and_can_answer_later() {
    let fake = Fake {
        delay: Duration::from_secs(60),
        slow: 1,
        ..knows_pick()
    };
    let rig = rig(&fake);
    let started = tokio::time::Instant::now();
    assert!(rig.added("r1", "rg route_gate").await.is_none());
    assert_eq!(started.elapsed(), PATIENCE);
    assert!(rig.added("r1", "rg route_gate").await.is_some());
}

#[tokio::test(start_paused = true)]
async fn the_index_answers_beside_the_search() {
    let fake = Fake {
        delay: Duration::from_secs(1),
        slow: 1,
        ..knows_pick()
    };
    let rig = rig_with(&fake, code(Duration::from_secs(3), false));
    let started = tokio::time::Instant::now();
    assert!(rig.added("r1", "rg route_gate").await.is_some());
    assert_eq!(started.elapsed(), Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn a_call_that_fails_fails_at_once() {
    let fake = Fake {
        delay: Duration::from_secs(1),
        slow: 1,
        ..knows_pick()
    };
    let rig = rig_with(&fake, code(Duration::ZERO, true));
    let started = tokio::time::Instant::now();
    let error = rig.run("r1", "rg route_gate").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Tool);
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert!(!rig.mark.seen());
}

#[tokio::test]
async fn an_answer_stays_short() {
    let long: Vec<Value> = (0..200)
        .map(|n| row(&format!("c{n}"), &"x".repeat(400), n))
        .collect();
    let mut answer = radius("a_b");
    answer["code"]["direct_callers"] = json!(long);
    let fake = Fake {
        answers: vec![
            ("a_b", answer.clone()),
            ("c_d", answer.clone()),
            ("e_f", answer.clone()),
            ("g_h", answer),
        ],
        ..Fake::default()
    };
    let text = rig(&fake)
        .added("r1", "rg 'a_b|c_d|e_f|g_h'")
        .await
        .unwrap();
    assert!(text.len() <= MOST_BYTES, "{}", text.len());
    assert!(text.contains("and 197 more"), "{text}");
    assert_eq!(fake.handles().len(), 3);
}

#[tokio::test]
async fn an_error_of_the_index_is_no_answer() {
    let fake = Fake {
        answers: vec![(
            "route_gate",
            json!({"ok": false, "error": {"code": "store_contended"}}),
        )],
        ..Fake::default()
    };
    let rig = rig(&fake);
    assert!(rig.added("r1", "rg route_gate").await.is_none());
    assert!(rig.added("r1", "rg route_gate").await.is_none());
    assert_eq!(fake.handles().len(), 2, "the run can ask again");
}

#[test]
fn only_a_tool_that_only_reads_answers() {
    let mark = Arc::new(Untrusted::default());
    let fake = Fake::default();
    assert!(Index::of(&[fake.tool(ToolEffect::Write)], &mark).is_none());
    assert!(Index::of(&[], &mark).is_none());
    let index = Index::of(&[fake.tool(ToolEffect::ReadOnly)], &mark).unwrap();
    assert!(format!("{index:?}").contains(TOOL));
}

#[tokio::test]
async fn the_tool_keeps_the_face_of_run_code() {
    let rig = rig(&Fake::default());
    assert_eq!(rig.tool.name(), "run_code");
    assert_eq!(rig.tool.effect(), ToolEffect::External);
    assert_eq!(rig.tool.labels(), [UNTRUSTED_INPUT]);
    assert!(format!("{:?}", rig.tool).contains("Reflexed"));
}

/// Regression: a path took the answer of a symbol whose whole name is the
/// last part of the path.
#[tokio::test]
async fn a_path_never_takes_the_answer_of_another_symbol() {
    let fake = Fake {
        answers: vec![("pick", radius("pick"))],
        ..Fake::default()
    };
    assert!(rig(&fake).added("r1", "rg gate::pick").await.is_none());
    let full = Fake {
        answers: vec![
            ("pick", radius("pick")),
            ("gate::pick", radius("gate::pick")),
        ],
        ..Fake::default()
    };
    let text = rig(&full).added("r1", "rg gate::pick").await.unwrap();
    assert!(text.contains("`gate::pick` is at"), "{text}");
    assert_eq!(full.handles(), ["gate::pick"]);
}

/// Regression: a call that failed kept its names, so the next try of the
/// run got no answer.
#[tokio::test(start_paused = true)]
async fn a_run_can_ask_again_after_a_call_that_failed() {
    for slow in [0, 1] {
        let fake = Fake {
            delay: Duration::from_secs(1),
            slow,
            ..knows_pick()
        };
        let tries = Arc::new(Mutex::new(0));
        let inner = FnTool::new("run_code", "Runs.", json!({}), move |_| {
            let tries = Arc::clone(&tries);
            async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                *tries.lock().unwrap() += 1;
                if *tries.lock().unwrap() == 1 {
                    return Err(AgentError::new(ErrorKind::Tool, "broken"));
                }
                Ok(json!({"stdout": "src/gate.rs:295:fn"}))
            }
        })
        .effect(ToolEffect::External)
        .label(UNTRUSTED_INPUT)
        .shared();
        let rig = rig_with(&fake, inner);
        rig.run("r1", "rg route_gate").await.unwrap_err();
        assert!(rig.added("r1", "rg route_gate").await.is_some(), "{slow}");
    }
}

/// Regression: a busy store at the second question counted as an answer.
#[tokio::test]
async fn an_error_at_the_second_question_is_no_answer() {
    let mut fake = knows_pick();
    fake.answers[1].1 = json!({"ok": false, "error": {"code": "store_contended"}});
    let rig = rig(&fake);
    assert!(rig.added("r1", "rg route_gate").await.is_none());
    assert!(rig.added("r1", "rg route_gate").await.is_none());
    assert_eq!(fake.handles().len(), 4, "the run can ask again");
}

#[tokio::test]
async fn an_answer_names_the_commit_that_the_index_read() {
    let mut fake = knows_pick();
    fake.answers[1].1["freshness"] = json!({"repositories": [{
        "name": "o/r",
        "head": {"state": "commit", "sha": "0123456789abcdef0123"},
        "scanned_at": "2026-12-31T17:00:00Z",
    }]});
    let text = rig(&fake).added("r1", "rg route_gate").await.unwrap();
    assert!(
        text.contains("As of commit 0123456789ab, read at 2026-12-31T17:00:00Z."),
        "{text}"
    );
}
