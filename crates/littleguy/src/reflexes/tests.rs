use autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT;
use autumn_harvest_agent::reversibility::{Inverse, TargetRef};
use autumn_harvest_agent::workspace::{Workspace, WorkspaceHandle};
use autumn_harvest_agent::{ErrorKind, FnTool, RunId};
use littleguy_core::Config;
use littleguy_core::reflex_verdict::Switch;
use littleguy_stores::SqliteStores;

use super::*;

const LOOK: &str = "x__look";

/// A search for a name asks a tool.
const SEARCH: &str = "[[reflex]]\nname = 'index'\n\
    when = { move = 'searches', symbol = true }\n\
    then = { ask = { tool = 'x__look', with = { names = '{symbols}', repo = '{repo}' } } }\n\
    expect_none = { move = 'searches', symbol = true }\n";

/// A tool that answers with `answer` after `delay`, and keeps its calls.
#[derive(Clone)]
struct Look {
    answer: Result<Value, ()>,
    delay: Duration,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Look {
    fn says(answer: Value) -> Self {
        Self {
            answer: Ok(answer),
            delay: Duration::ZERO,
            calls: Arc::default(),
        }
    }

    fn tool(&self, name: &str, effect: ToolEffect) -> Arc<dyn Tool> {
        let look = self.clone();
        FnTool::new(name, "Looks.", json!({}), move |input| {
            let look = look.clone();
            async move {
                look.calls.lock().unwrap().push(input);
                tokio::time::sleep(look.delay).await;
                look.answer
                    .map_err(|()| AgentError::new(ErrorKind::Tool, "busy"))
            }
        })
        .effect(effect)
        .label(UNTRUSTED_INPUT)
        .shared()
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

/// `name`, which answers each call with `result`.
fn inner(name: &str, result: Result<Value, ()>) -> Arc<dyn Tool> {
    let schema = json!({"type": "object", "properties": {"project": {"type": "string"}}});
    FnTool::new(name, "Runs.", schema, move |_| {
        let result = result.clone();
        async move { result.map_err(|()| AgentError::new(ErrorKind::Tool, "broken")) }
    })
    .effect(ToolEffect::External)
    .shared()
}

fn ran(code: i64, output: &str) -> Value {
    json!({"exit_code": code, "timed_out": false, "stdout": output, "stderr": ""})
}

struct Rig {
    book: Arc<Book>,
    mark: Arc<Untrusted>,
    stores: Arc<SqliteStores>,
}

fn rig(rules: &str, tools: &[Arc<dyn Tool>]) -> Rig {
    rig_with(rules, None, tools)
}

fn rig_with(rules: &str, of_skills: Option<OfSkills>, tools: &[Arc<dyn Tool>]) -> Rig {
    let config = Config::parse(&format!("owner = 'mark'\n{rules}")).unwrap();
    let mark = Arc::new(Untrusted::default());
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    // No op is held back, save in the test of that.
    for reflex in &config.reflex {
        stores.set_reflex(&reflex.name, Switch::Kept).unwrap();
    }
    let repos = BTreeMap::from([(String::from("app"), String::from("owner/app"))]);
    let measure = Measure::new(Some(Arc::clone(&stores)));
    let book = Book::new(&config.reflex, of_skills, tools, repos, measure, &mark).unwrap();
    Rig {
        book: Arc::new(book),
        mark,
        stores,
    }
}

async fn call(tool: &Arc<dyn Tool>, run: &str, input: Value) -> Result<Value, AgentError> {
    tool.execute(input, &ToolContext::new(RunId::new(run), "c"))
        .await
}

fn script(code: &str) -> Value {
    json!({"project": "app", "runtime": "bash", "code": code})
}

fn texts(result: &Value, key: &str) -> Vec<String> {
    result[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| entry["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_search_for_a_name_gets_the_answer_of_the_tool() {
    let look = Look::says(json!("route_gate is at src/gate.rs:295.\u{7}"));
    let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
    let code = rig.book.wrap(inner("run_code", Ok(ran(0, "one line"))));

    let plain = call(&code, "r", script("rg 'plain words'")).await.unwrap();
    assert_eq!(plain, ran(0, "one line"));
    assert!(!rig.mark.seen());

    let found = call(&code, "r", script("rg 'route_gate|GateCode' src"))
        .await
        .unwrap();
    assert_eq!(
        texts(&found, REFLEX_KEY),
        ["route_gate is at src/gate.rs:295."]
    );
    assert_eq!(found[REFLEX_KEY][0]["from"], "index");
    assert_eq!(found["stdout"], "one line");
    assert!(rig.mark.seen());
    let sent = json!({"names": "route_gate GateCode", "repo": "owner/app"});
    assert_eq!(look.calls(), [sent]);

    // The run met the first name, so only the new one goes out.
    let again = call(&code, "r", script("rg route_gate; rg fresh_name"))
        .await
        .unwrap();
    assert_eq!(texts(&again, REFLEX_KEY).len(), 1);
    assert_eq!(look.calls()[1]["names"], "fresh_name");
    // Another run asks again.
    call(&code, "s", script("rg route_gate")).await.unwrap();
    assert_eq!(look.calls().len(), 3);
}

#[tokio::test]
async fn a_rule_with_a_repository_answers_only_a_project() {
    let look = Look::says(json!("known"));
    let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
    let code = rig.book.wrap(inner("run_code", Ok(ran(0, ""))));
    for project in [json!(null), json!("other")] {
        let input = json!({"project": project, "runtime": "bash", "code": "rg route_gate"});
        let found = call(&code, "r", input).await.unwrap();
        assert!(found.get(REFLEX_KEY).is_none());
    }
    assert_eq!(look.calls(), [] as [Value; 0]);
}

#[tokio::test]
async fn a_tool_with_nothing_to_say_adds_nothing() {
    for answer in [json!(""), json!(" \n"), json!(null)] {
        let look = Look::says(answer);
        let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
        let code = rig.book.wrap(inner("run_code", Ok(ran(0, ""))));
        for _ in 0..2 {
            let found = call(&code, "r", script("rg route_gate")).await.unwrap();
            assert_eq!(found, ran(0, ""));
        }
        // It answered, so the run does not ask again.
        assert_eq!(look.calls().len(), 1);
        assert!(!rig.mark.seen());
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_or_broken_tool_adds_nothing_and_is_asked_again() {
    for (answer, delay) in [(Ok(json!("late")), PATIENCE * 2), (Err(()), Duration::ZERO)] {
        let look = Look {
            delay,
            answer,
            calls: Arc::default(),
        };
        let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
        let code = rig.book.wrap(inner("run_code", Ok(ran(0, ""))));
        for _ in 0..2 {
            let started = tokio::time::Instant::now();
            let found = call(&code, "r", script("rg route_gate")).await.unwrap();
            assert_eq!(found, ran(0, ""));
            assert!(started.elapsed() <= PATIENCE + Duration::from_millis(50));
        }
        assert_eq!(look.calls().len(), 2);
    }
}

#[tokio::test]
async fn a_call_that_fails_keeps_its_error_and_the_next_one_can_ask() {
    let look = Look::says(json!("known"));
    let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
    let broken = rig.book.wrap(inner("run_code", Err(())));
    let error = call(&broken, "r", script("rg route_gate"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("broken"), "{error}");
    assert!(!rig.mark.seen());
    let code = rig.book.wrap(inner("run_code", Ok(ran(0, ""))));
    let found = call(&code, "r", script("rg route_gate")).await.unwrap();
    assert_eq!(texts(&found, REFLEX_KEY), ["known"]);
}

#[tokio::test]
async fn a_result_that_is_no_object_stays_as_it_is() {
    let rules = "[[reflex]]\nname = 'a'\nwhen = { move = 'calls', tool = 'x__*' }\n\
                 then = { say = 'hi' }\nexpect_none = { move = 'runs' }";
    let rig = rig(rules, &[]);
    let tool = rig.book.wrap(inner("x__list", Ok(json!("a text"))));
    assert_eq!(call(&tool, "r", json!({})).await.unwrap(), "a text");
    let (_, texts) = rig.stores.reflex_in_run("a", 0, "r", 0).unwrap();
    assert_eq!(texts.all, 0);
}

#[test]
fn a_reflex_asks_only_a_tool_that_reads_and_is_not_the_web() {
    let look = Look::says(json!("x"));
    let code = inner("run_code", Ok(json!({})));
    let wraps = |rules: &str, tool: Arc<dyn Tool>| {
        let wrapped = rig(rules, &[tool]).book.wrap(Arc::clone(&code));
        !Arc::ptr_eq(&wrapped, &code)
    };
    assert!(wraps(SEARCH, look.tool(LOOK, ToolEffect::ReadOnly)));
    assert!(!wraps(SEARCH, look.tool(LOOK, ToolEffect::Write)));
    assert!(!wraps(SEARCH, look.tool("x__other", ToolEffect::ReadOnly)));
    let web = SEARCH.replace(LOOK, "web_fetch");
    assert!(!wraps(&web, look.tool("web_fetch", ToolEffect::ReadOnly)));
}

#[test]
fn a_tool_carries_the_labels_of_the_answer_that_it_can_hold() {
    let look = Look::says(json!("x"));
    let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
    let code = rig.book.wrap(inner("run_code", Ok(json!({}))));
    assert_eq!(code.labels(), [UNTRUSTED_INPUT]);
    assert_eq!(code.effect(), ToolEffect::External);
    // `grep_files` of the workspace takes no project, so the rule never
    // answers it.
    let grep = FnTool::new("grep_files", "Greps.", json!({}), |_| async {
        Ok(json!({}))
    })
    .shared();
    assert_eq!(rig.book.wrap(grep).labels(), [] as [String; 0]);
    let other = inner("recall", Ok(json!({})));
    assert!(Arc::ptr_eq(&rig.book.wrap(Arc::clone(&other)), &other));
}

#[tokio::test]
async fn a_text_of_the_config_comes_at_its_count_and_leaves_no_mark() {
    let rules = "[[reflex]]\nname = 'slow-down'\nwhen = { move = 'edits', times = 3 }\n\
                 then = { say = 'The third edit of {path}. Run the tests.' }\n\
                 expect = { move = 'runs' }";
    let rig = rig(rules, &[]);
    let edit = rig.book.wrap(inner("write_file", Ok(json!({}))));
    let mut said = Vec::new();
    for path in ["a.rs", "a.rs", "b.rs", "a.rs", "a.rs"] {
        let found = call(&edit, "r", json!({"path": path})).await.unwrap();
        said.push(texts(&found, NOTE_KEY));
    }
    let text = vec![String::from("The third edit of a.rs. Run the tests.")];
    assert_eq!(said, [vec![], vec![], vec![], text, vec![]]);
    assert!(!rig.mark.seen());
}

#[tokio::test]
async fn a_script_that_fails_matches_on_its_output() {
    let rules = "[[reflex]]\nname = 'types'\n\
                 when = { move = 'fails', command = 'cargo *', output = 'E0308' }\n\
                 then = { say = 'Read the types.' }\nexpect_none = { move = 'fails' }";
    let rig = rig(rules, &[]);
    for (exit, output, says) in [(0, "E0308", 0), (101, "E0001", 0), (101, "E0308", 1)] {
        let code = rig.book.wrap(inner("run_code", Ok(ran(exit, output))));
        let found = call(&code, "r", script("cargo check")).await.unwrap();
        assert_eq!(texts(&found, NOTE_KEY).len(), says, "{exit} {output}");
    }
}

#[tokio::test]
async fn a_held_op_asks_too_and_shows_nothing() {
    let look = Look::says(json!("known"));
    let rig = rig(SEARCH, &[look.tool(LOOK, ToolEffect::ReadOnly)]);
    rig.stores.set_reflex("index", Switch::On).unwrap();
    let code = rig.book.wrap(inner("run_code", Ok(ran(0, ""))));
    let (shown, back) = measure::tests::runs("index", 1, 1);
    let version = rig.book.rules[0].version;
    for (run, says) in [(&shown[0], 1), (&back[0], 0)] {
        let found = call(&code, run, script("rg route_gate")).await.unwrap();
        assert_eq!(texts(&found, REFLEX_KEY).len(), says);
        let (_, texts) = rig.stores.reflex_in_run("index", version, run, 0).unwrap();
        assert_eq!(texts.own, 1);
    }
    assert_eq!(look.calls().len(), 2);
    // A later search for a name is what the text should make needless.
    call(&code, &shown[0], script("rg other_name"))
        .await
        .unwrap();
    let settled = jiff::Timestamp::now().as_millisecond() + 2 * 60 * 60 * 1000;
    let arms = rig
        .stores
        .reflex_standing("index", version, settled)
        .unwrap()
        .arms;
    assert_eq!((arms.shown, arms.shown_did), (1, 0));
    assert_eq!((arms.held, arms.held_did), (1, 1));
}

#[tokio::test]
async fn one_op_gets_three_texts_at_most() {
    let rule = |name: &str| {
        format!(
            "[[reflex]]\nname = '{name}'\nwhen = {{ move = 'runs' }}\n\
             then = {{ say = '{name}' }}\nexpect_none = {{ move = 'reads' }}\n"
        )
    };
    let rig = rig(&["a", "b", "c", "d"].map(rule).concat(), &[]);
    let code = rig.book.wrap(inner("run_code", Ok(ran(0, ""))));
    let found = call(&code, "r", script("ls")).await.unwrap();
    assert_eq!(texts(&found, NOTE_KEY), ["a", "b", "c"]);
    let found = call(&code, "r", script("pwd")).await.unwrap();
    assert!(found.get(NOTE_KEY).is_none());
}

/// An inner reflex, such as the built-in one, speaks while the call runs.
#[tokio::test]
async fn a_text_that_came_during_the_call_takes_its_place_in_the_op() {
    let rule = |name: &str| {
        format!(
            "[[reflex]]\nname = '{name}'\nwhen = {{ move = 'runs' }}\n\
             then = {{ say = '{name}' }}\nexpect_none = {{ move = 'reads' }}\n"
        )
    };
    let rig = rig(&["a", "b", "c"].map(rule).concat(), &[]);
    let measure = Measure::new(Some(Arc::clone(&rig.stores)));
    let speaks = FnTool::new("run_code", "Runs.", json!({}), move |_| {
        let other = Measured {
            name: "other",
            version: 1,
            wants_it: true,
        };
        measure.said(&other, "r", Act::Speak, 4);
        async { Ok(ran(0, "")) }
    })
    .shared();
    let code = rig.book.wrap(speaks);
    let found = call(&code, "r", script("ls")).await.unwrap();
    assert_eq!(texts(&found, NOTE_KEY), ["a", "b"]);
}

/// A file change that can be undone.
#[derive(Debug)]
struct Undoable;

impl Tool for Undoable {
    fn name(&self) -> &'static str {
        "write_file"
    }

    fn description(&self) -> &'static str {
        "Writes."
    }

    fn input_schema(&self) -> Value {
        json!({})
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async { Ok(json!({})) })
    }

    fn execute_effect<'a>(
        &'a self,
        _input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let target = TargetRef::new("file:a.rs").unwrap();
        let token = UndoToken::new(ctx.effect_key(), target, Inverse::Discard);
        Box::pin(async move { Ok(Executed::new(json!({"path": "a.rs"})).with_undo(token)) })
    }
}

#[tokio::test]
async fn a_change_with_an_undo_keeps_it_and_gets_the_text() {
    let rules = "[[reflex]]\nname = 'a'\nwhen = { move = 'edits' }\n\
                 then = { say = 'Run the tests.' }\nexpect = { move = 'runs' }";
    let edit = rig(rules, &[]).book.wrap(Arc::new(Undoable));
    let ctx = ToolContext::new(RunId::new("r"), "c");
    let input = json!({"path": "a.rs"});
    let done = edit.execute_effect(input, &ctx).await.unwrap();
    assert_eq!(texts(&done.output, NOTE_KEY), ["Run the tests."]);
    assert_eq!(done.undo.unwrap().key(), ctx.effect_key());
}

/// A tool that reads the workspace, such as `grep_files`.
#[derive(Debug)]
struct Files;

impl Tool for Files {
    fn name(&self) -> &str {
        LOOK
    }

    fn description(&self) -> &'static str {
        "Reads."
    }

    fn input_schema(&self) -> Value {
        json!({})
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        let has = ctx.workspace.is_some() && ctx.call_id == "reflex" && ctx.approval.is_none();
        Box::pin(async move { Ok(json!(if has { "the files" } else { "" })) })
    }
}

#[tokio::test]
async fn an_asked_tool_reads_the_workspace_of_the_call() {
    let code = rig(SEARCH, &[Arc::new(Files)])
        .book
        .wrap(inner("run_code", Ok(ran(0, ""))));
    let mut ctx = ToolContext::new(RunId::new("r"), "c");
    ctx.workspace = Some(WorkspaceHandle::new(Workspace::default()));
    ctx.approval = Some(String::from("yes"));
    let found = code.execute(script("rg route_gate"), &ctx).await.unwrap();
    assert_eq!(texts(&found, REFLEX_KEY), ["the files"]);
}

#[test]
fn an_entry_goes_after_the_one_of_another_reflex() {
    let mut value = json!({"reflexes": [1], "odd": 3});
    append(&mut value, "reflexes", json!(2));
    append(&mut value, "odd", json!(2));
    assert_eq!(value, json!({"reflexes": [1, 2], "odd": [2]}));
}

/// A reflex that names a skill, over a folder that holds it.
#[cfg(feature = "skills")]
fn skill_rig(dir: &std::path::Path) -> Rig {
    // No skill has the name of its folder. The folder `gone` holds another.
    for (folder, name, when) in [
        ("links", "fix-linking", "A link step that fails."),
        ("gone", "other", "Another thing."),
    ] {
        let folder = dir.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        let text = crate::skills::render(name, when, "Steps.", None);
        std::fs::write(folder.join(crate::skills::SKILL_FILE), text).unwrap();
    }
    let rules = "[[reflex]]\nname = 'linker'\nwhen = { move = 'fails' }\n\
                 then = { skill = 'fix-linking' }\n\
                 [[reflex]]\nname = 'gone'\nwhen = { move = 'fails' }\nthen = { skill = 'gone' }";
    let mut rig = rig(rules, &[]);
    let skills = crate::plans::SkillsDir::default();
    skills.set(Some(dir.to_owned()));
    let book = Arc::into_inner(rig.book).unwrap().with_skills(&skills);
    rig.book = Arc::new(book);
    rig
}

#[cfg(feature = "skills")]
#[tokio::test]
async fn a_failure_names_the_skill_for_it_until_the_run_loads_it() {
    use autumn_harvest_agent::{AllowAll, ToolRules};

    let dir = tempfile::tempdir().unwrap();
    let rig = skill_rig(dir.path());
    let code = rig
        .book
        .wrap(inner("run_code", Ok(ran(1, "linking failed"))));
    let found = call(&code, "r", script("make a")).await.unwrap();
    // No skill is named `gone`, so nothing names it.
    assert_eq!(
        texts(&found, NOTE_KEY),
        ["The skill fix-linking is for this: A link step that fails. Read it with load_skill."]
    );

    let load = |skill: &str| {
        serde_json::from_value::<ToolCall>(
            json!({"id": "1", "name": "load_skill", "arguments": {"name": skill}}),
        )
        .unwrap()
    };
    let info = RunInfo {
        run_id: RunId::new("r"),
        session_id: None,
        steps_used: 0,
        max_steps: 8,
        usage: autumn_harvest_agent::TokenUsage::default(),
        unattended: false,
    };
    let policy = |inner: Arc<dyn ToolPolicy>| Loads {
        inner,
        book: Arc::clone(&rig.book),
    };
    let version = rig.book.rules[0].version;
    let later = || {
        let settled = i64::MAX;
        let standing = rig.stores.reflex_standing("linker", version, settled);
        rig.book.rules[0].measured().arms(&standing.unwrap())
    };
    // A load that the policy refuses is no load.
    let none = ToolRules::only_effects(&std::collections::BTreeSet::new());
    policy(Arc::new(none))
        .decide(&load("fix-linking"), None, &info)
        .await;
    assert_eq!(later().shown_did, 0);
    let decision = policy(Arc::new(AllowAll))
        .decide(&load("fix-linking"), None, &info)
        .await;
    assert!(matches!(decision, ToolDecision::Allow));
    assert_eq!((later().shown, later().shown_did), (1, 1));

    let found = call(&code, "r", script("make b")).await.unwrap();
    assert!(found.get(NOTE_KEY).is_none());
}

/// The reflexes of the skill `fix`, whose rules are `rules`.
#[cfg(feature = "skills")]
fn brought(rules: &str) -> Vec<Reflex> {
    littleguy_core::reflex_skill::of_skill("fix", &format!("```reflexes\n{rules}\n```")).unwrap()
}

#[cfg(feature = "skills")]
const BROUGHT: &str = "[[reflex]]\nname = 'red'\nwhen = { move = 'fails' }\n\
    then = { say = 'Read the log.' }\nexpect = { move = 'reads' }";

#[cfg(feature = "skills")]
#[tokio::test]
async fn a_skill_brings_its_reflex_while_the_tools_stay() {
    let skills = OfSkills::default();
    let rig = rig_with("", Some(skills.clone()), &[]);
    let code = rig.book.wrap(inner("run_code", Ok(ran(1, "broken"))));
    let silent = call(&code, "a", script("make")).await.unwrap();
    assert!(silent[NOTE_KEY].is_null());

    skills.set(&brought(BROUGHT));
    rig.stores.set_reflex("fix/red", Switch::Kept).unwrap();
    let found = call(&code, "b", script("make")).await.unwrap();
    assert_eq!(texts(&found, NOTE_KEY), ["Read the log."]);
    assert_eq!(found[NOTE_KEY][0]["from"], "fix/red");
    // A changed rule is a new one, also in the same run.
    skills.set(&brought(&BROUGHT.replace("the log", "the error")));
    let found = call(&code, "b", script("make")).await.unwrap();
    assert_eq!(texts(&found, NOTE_KEY), ["Read the error."]);

    skills.set(&[]);
    let silent = call(&code, "c", script("make")).await.unwrap();
    assert!(silent[NOTE_KEY].is_null());
}

#[cfg(feature = "skills")]
#[tokio::test]
async fn a_trial_of_a_skill_holds_no_reflex_back() {
    let skills = OfSkills::default();
    skills.set(&brought(BROUGHT));
    let rig = rig_with("", Some(skills.clone()), &[]);
    let code = rig.book.wrap(inner("run_code", Ok(ran(1, "broken"))));
    let mut silent = 0;
    for run in 0..16 {
        let found = call(&code, &format!("r{run}"), script("make"))
            .await
            .unwrap();
        silent += usize::from(found[NOTE_KEY].is_null());
    }
    assert!(silent > 0, "one op in four is held back");

    skills.in_trial();
    for run in 16..32 {
        let found = call(&code, &format!("r{run}"), script("make"))
            .await
            .unwrap();
        assert_eq!(texts(&found, NOTE_KEY), ["Read the log."]);
    }
}
