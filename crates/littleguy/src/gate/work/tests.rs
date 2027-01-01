use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest_agent::{FnTool, RunId};
use littleguy_core::gate::{Answers, Ask, SURE};

use super::*;

/// A gate that counts its requests and keeps each text. It says yes to each
/// piece whose name is in the text.
#[derive(Debug, Default)]
struct Named {
    calls: AtomicUsize,
    texts: Mutex<Vec<String>>,
    down: std::sync::atomic::AtomicBool,
}

impl Named {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Gate for Named {
    fn name(&self) -> &'static str {
        "named"
    }

    fn ask<'a>(
        &'a self,
        state: &'a str,
        asks: &'a [Ask],
        questions: &'a [Question],
    ) -> BoxFuture<'a, Result<Answers, AgentError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.texts.lock().unwrap().push(state.to_owned());
            if self.down.load(Ordering::SeqCst) {
                return Err(littleguy_core::refusal::refused("down"));
            }
            let score = |ask: &Ask| match ask {
                Ask::Piece(at) => SURE * u16::from(state.contains(&questions[*at].name)),
                Ask::Need(_) | Ask::Group(..) => SURE,
            };
            Ok(Answers {
                scores: asks.iter().map(score).collect(),
                model: String::from("named-1"),
            })
        })
    }
}

/// `list_plans` with the fixed `answer`, behind a gate that knows the tools
/// `mail` and `ci`. The run `t` is a tick.
struct Bench {
    tool: Arc<dyn Tool>,
    asked: Arc<Named>,
    gate: Arc<WorkGate>,
}

fn bench(answer: Value) -> Bench {
    let config =
        Config::parse("owner = \"mark\"\n[gate]\nbackend = \"words\"\ntimeout_ms = 5000").unwrap();
    let asked = Arc::new(Named::default());
    let gate = Arc::new(WorkGate::default());
    let pieces = ["mail", "ci"].map(|name| (name.to_owned(), String::from("A tool.")));
    gate.arm(
        &config,
        Some(Arc::clone(&asked) as Arc<dyn Gate>),
        pieces.to_vec(),
        &SkillsDir::default(),
    );
    let watched = Arc::new(Watched::default());
    watched.note_tick("t");
    let tool = FnTool::new(LIST_PLANS, "Lists.", json!({}), move |_| {
        let answer = answer.clone();
        async move { Ok(answer) }
    })
    .shared();
    Bench {
        tool: Worked::wrap(tool, &gate, &watched),
        asked,
        gate,
    }
}

impl Bench {
    async fn call(&self, run: &str) -> Value {
        let ctx = ToolContext::new(RunId::new(run), "c-1");
        self.tool.execute(json!({}), &ctx).await.unwrap()
    }
}

fn goal(title: &str, due: bool) -> Value {
    json!({"id": 1, "status": "active", "title": title, "why": "It matters.", "due": due,
           "notes": [{"text": "Read the mail."}, {"text": "Next, the build."}]})
}

#[tokio::test]
async fn each_due_piece_of_work_gets_its_own_names() {
    let bench = bench(json!({
        "goals": [goal("Watch ci", true), goal("Sort mail", false)],
        "wakes": [{"about": "Look at mail", "due": true}, {"about": "ci later", "due": false}],
        "ideas": [{"id": 3, "title": "mail and ci"}],
    }));
    let answer = bench.call("t").await;
    let fits = |value: &Value| value[FITS].as_str().unwrap_or_default().to_owned();
    assert!(fits(&answer["goals"][0]).starts_with("Tools that fit this work: `ci`."));
    assert!(fits(&answer["wakes"][0]).contains("`mail`"));
    for other in [
        &answer["goals"][1],
        &answer["wakes"][1],
        &answer["ideas"][0],
    ] {
        assert_eq!(other.get(FITS), None, "{other}");
    }
    assert_eq!(bench.asked.calls(), 2, "one request for each piece of work");
}

#[tokio::test]
async fn an_idea_or_an_active_goal_read_in_full_gets_its_names() {
    let idea = json!({"idea": {"title": "Faster ci", "body": "Slow.", "notes": []}});
    assert!(bench(idea).call("t").await["idea"].get(FITS).is_some());
    let mut full = json!({"goal": goal("Watch ci", false)});
    assert!(
        bench(full.clone()).call("t").await["goal"]
            .get(FITS)
            .is_some()
    );
    full["goal"]["status"] = json!("proposed");
    let proposed = bench(full);
    assert_eq!(proposed.call("t").await["goal"].get(FITS), None);
    assert_eq!(proposed.asked.calls(), 0, "the owner has not accepted it");
}

#[tokio::test]
async fn the_gate_reads_the_newest_note_only() {
    let bench = bench(json!({"goals": [goal("Watch ci", true)]}));
    bench.call("t").await;
    assert_eq!(
        *bench.asked.texts.lock().unwrap(),
        ["To do: Watch ci\nIt matters.\nNext, the build."]
    );
}

#[tokio::test]
async fn a_run_that_is_no_tick_asks_nothing() {
    let plans = json!({"goals": [goal("Watch ci", true)]});
    let bench = bench(plans.clone());
    assert_eq!(bench.call("person").await, plans);
    assert_eq!(bench.asked.calls(), 0);
    assert_eq!(bench.gate.take(""), None);
}

#[tokio::test]
async fn a_tick_with_no_work_asks_nothing() {
    let bench = bench(json!({"goals": [goal("Watch ci", false)], "ideas": [], "wakes": []}));
    bench.call("t").await;
    assert_eq!(bench.asked.calls(), 0);
}

#[tokio::test]
async fn the_same_work_is_asked_once_in_a_tick() {
    let bench = bench(json!({"goals": [goal("Watch ci", true)]}));
    let first = bench.call("t").await;
    assert_eq!(bench.call("t").await, first);
    assert_eq!(bench.asked.calls(), 1);
}

#[tokio::test]
async fn a_gate_that_fails_leaves_the_plans_as_they_are_and_is_asked_again() {
    let plans = json!({"goals": [goal("Watch ci", true)]});
    let bench = bench(plans.clone());
    bench.asked.down.store(true, Ordering::SeqCst);
    assert_eq!(bench.call("t").await, plans);
    bench.asked.down.store(false, Ordering::SeqCst);
    assert!(bench.call("t").await["goals"][0].get(FITS).is_some());
}

#[tokio::test]
async fn an_ended_tick_is_taken_once_with_all_its_names() {
    let bench = bench(json!({
        "goals": [goal("Watch ci", true)],
        "wakes": [{"about": "Look at mail", "due": true}],
    }));
    bench.call("t").await;
    assert_eq!(bench.gate.take("t"), None, "the tick still runs");
    let routed = bench.gate.take("next").unwrap();
    let mut names = routed.names();
    names.sort_unstable();
    assert_eq!(names, [("ci", SURE), ("mail", SURE)]);
    assert!(routed.fingerprint.starts_with("tick/named/named-1/"));
    assert_eq!(bench.gate.take("next"), None);
}

#[tokio::test]
async fn with_no_gate_a_tick_still_counts_its_loads() {
    let plans = json!({"goals": [goal("Watch ci", true)]});
    let bench = bench(plans.clone());
    let config = Config::parse("owner = \"mark\"").unwrap();
    bench
        .gate
        .arm(&config, None, Vec::new(), &SkillsDir::default());
    assert_eq!(bench.call("t").await, plans);
    let routed = bench.gate.take("").unwrap();
    assert_eq!(
        (routed.fingerprint.as_str(), routed.named.len()),
        ("tick/off", 0)
    );
}

#[test]
fn only_list_plans_is_wrapped() {
    let tool = FnTool::new("plan", "Plans.", json!({}), |_| async { Ok(Value::Null) }).shared();
    let same = Worked::wrap(Arc::clone(&tool), &Arc::default(), &Arc::default());
    assert!(Arc::ptr_eq(&tool, &same));
}
