use std::sync::Mutex;

use autumn_harvest_agent::{RunId, StopReason, ToolDefinition};
use littleguy_core::catalog::{DEFAULT_LIMIT, MAX_LIMIT};
use littleguy_models::prefix::MEMORY_HEAD;
use proptest::prelude::*;

use super::*;

/// The skill listing as the engine writes it, in name order.
fn engine_listing(skills: &[(&str, &str)]) -> String {
    let mut sorted = skills.to_vec();
    sorted.sort_unstable();
    let mut text = format!("{SKILLS_HEADING}\n\n{}\n", engine_sentence());
    for (name, summary) in sorted {
        text.push_str("\n- `");
        text.push_str(name);
        text.push_str("`: ");
        text.push_str(summary);
    }
    text
}

/// A system prompt as the engine builds it: the system text, the listing,
/// then the memory snapshot.
fn system(skills: &[(&str, &str)], notes: &str) -> String {
    format!(
        "You are littleguy.\n\n{}\n\n{MEMORY_HEAD}\n{notes}",
        engine_listing(skills)
    )
}

fn keep(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn discover_definition() -> ToolDefinition {
    tool(&SkillsDir::default(), None).definition()
}

/// The engine tool `load_skill`, as a run with skills offers it.
fn load_definition() -> ToolDefinition {
    ToolDefinition {
        name: LOAD_SKILL_TOOL.to_owned(),
        description: String::from("Load the text of one skill."),
        input_schema: json!({"type": "object"}),
    }
}

fn request(system_text: &str) -> ChatRequest {
    ChatRequest {
        messages: vec![
            ChatMessage::text(ChatRole::System, system_text),
            ChatMessage::text(ChatRole::User, "hello"),
        ],
        tools: vec![load_definition(), discover_definition()],
        max_tokens: None,
        temperature: None,
        draw: None,
    }
}

fn system_of(request: &ChatRequest) -> String {
    request
        .messages
        .iter()
        .filter(|message| message.role == ChatRole::System)
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

// The listing.

#[test]
fn the_engine_listing_is_the_form_that_the_engine_tests() {
    // The engine test `skill::tests` expects exactly this text.
    assert_eq!(
        engine_listing(&[("triage", "Sort."), ("refund", "Pay.")]),
        "## Skills\n\nCall `load_skill` with a name to read a skill.\n\n- `refund`: Pay.\n- `triage`: Sort."
    );
}

#[test]
fn the_listing_keeps_the_core_skills_and_names_discover_skills() {
    let text = system(
        &[
            ("refund", "Pay."),
            ("triage", "Sort."),
            ("zebra", "Stripes."),
        ],
        "a note",
    );
    let seen = shown_text(&text, Some(&keep(&["triage"]))).unwrap();
    assert_eq!(
        seen,
        format!(
            "You are littleguy.\n\n## Skills\n\nCall `discover_skills` to find a skill. Call \
             `load_skill` with a name to read a skill. {REQUEST_WINS}\n\n- `triage`: Sort.\n\n{MEMORY_HEAD}\na note"
        )
    );
}

#[test]
fn with_no_core_skill_the_listing_is_the_two_sentences() {
    let text = system(&[("refund", "Pay.")], "a note");
    let seen = shown_text(&text, Some(&BTreeSet::new())).unwrap();
    assert_eq!(
        seen,
        format!(
            "You are littleguy.\n\n## Skills\n\nCall `discover_skills` to find a skill. Call \
             `load_skill` with a name to read a skill. {REQUEST_WINS}\n\n{MEMORY_HEAD}\na note"
        )
    );
}

#[test]
fn a_new_skill_that_is_not_core_leaves_the_prompt_as_it_was() {
    let core = keep(&["triage"]);
    let before = shown_text(&system(&[("triage", "Sort.")], "n"), Some(&core)).unwrap();
    let after = shown_text(
        &system(&[("triage", "Sort."), ("refund", "Pay.")], "n"),
        Some(&core),
    )
    .unwrap();
    assert_eq!(before, after);
}

#[test]
fn a_prompt_with_no_snapshot_ends_with_the_listing() {
    let text = format!("You are littleguy.\n\n{}", engine_listing(&[("a", "One.")]));
    let seen = shown_text(&text, Some(&keep(&["a"]))).unwrap();
    assert!(seen.ends_with("\n\n- `a`: One."), "{seen}");
    // A prompt that is all listing works too.
    let only = shown_text(&engine_listing(&[("a", "One.")]), Some(&BTreeSet::new())).unwrap();
    assert!(only.starts_with(SKILLS_HEADING), "{only}");
}

#[test]
fn a_prompt_with_no_listing_stays_as_it_is() {
    assert_eq!(
        shown_text("You are littleguy.", Some(&BTreeSet::new())),
        None
    );
    let quoted = format!("Never write \"{SKILLS_HEADING}\" yourself.\n\n{MEMORY_HEAD}\nn");
    assert_eq!(shown_text(&quoted, Some(&BTreeSet::new())), None);
}

#[test]
fn a_heading_quoted_in_the_system_text_stays_as_it_is() {
    let quoted = format!(
        "You are littleguy.\n\n{}\n\nMore rules here.",
        engine_listing(&[("old", "Quoted.")])
    );
    // Text after the quote is not a listing line, so nothing changes.
    assert_eq!(shown_text(&quoted, Some(&BTreeSet::new())), None);
    // The real listing comes last, and only it changes.
    let text = format!(
        "{quoted}\n\n{}\n\n{MEMORY_HEAD}\nn",
        engine_listing(&[("real", "One.")])
    );
    let seen = shown_text(&text, Some(&BTreeSet::new())).unwrap();
    assert!(seen.contains("- `old`: Quoted."), "{seen}");
    assert!(!seen.contains("- `real`: One."), "{seen}");
}

#[test]
fn a_system_text_that_starts_with_the_heading_still_gets_the_lens() {
    for own in [
        "## Skills I have\nI write well.",
        "## Skillset",
        SKILLS_HEADING,
    ] {
        let text = format!(
            "{own}\n\n{}\n\n{MEMORY_HEAD}\nn",
            engine_listing(&[("a", "One."), ("b", "Two.")])
        );
        let seen = shown_text(&text, Some(&keep(&["a"]))).unwrap();
        assert!(
            seen.starts_with(&format!(
                "{own}\n\n{SKILLS_HEADING}\n\nCall `discover_skills`"
            )),
            "{seen}"
        );
        assert!(seen.contains("- `a`: One."), "{seen}");
        assert!(!seen.contains("- `b`: Two."), "{seen}");
    }
}

#[test]
fn a_heading_in_a_note_stays_as_it_is() {
    let note = engine_listing(&[("in-a-note", "Kept.")]);
    let text = format!("You are littleguy.\n\n{MEMORY_HEAD}\n\n{note}");
    assert_eq!(shown_text(&text, Some(&BTreeSet::new())), None);
    let both = system(&[("real", "One.")], &format!("\n{note}"));
    let seen = shown_text(&both, Some(&BTreeSet::new())).unwrap();
    assert!(seen.contains("- `in-a-note`: Kept."), "{seen}");
    assert!(!seen.contains("- `real`"), "{seen}");
}

#[test]
fn a_line_that_is_not_a_skill_stops_the_rewrite() {
    let bad = format!(
        "{SKILLS_HEADING}\n\n{}\n\n- `Not A Name`: x",
        engine_sentence()
    );
    assert_eq!(shown_text(&bad, Some(&BTreeSet::new())), None);
    let empty = format!("{SKILLS_HEADING}\n\n{}\n", engine_sentence());
    assert_eq!(shown_text(&empty, Some(&BTreeSet::new())), None);
}

fn skill_name() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_-]{0,12}"
}

fn summary() -> impl Strategy<Value = String> {
    // A summary is one line. It may quote a heading or a backtick.
    "[A-Za-z0-9 .,`:#-]{1,40}"
}

proptest! {
    /// A skill that is not core never changes the prompt, and each core
    /// skill shows with its line.
    #[test]
    fn the_prompt_depends_only_on_the_core_skills(
        skills in proptest::collection::btree_map(skill_name(), summary(), 1..8),
        core_mask in proptest::collection::vec(any::<bool>(), 8),
        extra in (skill_name(), summary()),
        notes in "[A-Za-z0-9 \n#]{0,40}",
    ) {
        let core: BTreeSet<String> = skills
            .keys()
            .zip(&core_mask)
            .filter(|(_, kept)| **kept)
            .map(|(name, _)| name.clone())
            .collect();
        prop_assume!(!skills.contains_key(&extra.0));
        let pairs: Vec<(&str, &str)> =
            skills.iter().map(|(n, s)| (n.as_str(), s.as_str())).collect();
        let mut more = pairs.clone();
        more.push((extra.0.as_str(), extra.1.as_str()));
        let before = shown_text(&system(&pairs, &notes), Some(&core)).unwrap();
        let after = shown_text(&system(&more, &notes), Some(&core)).unwrap();
        prop_assert_eq!(&before, &after);
        for (name, line) in &skills {
            let shown = before.contains(&format!("\n- `{name}`: {line}"));
            prop_assert_eq!(shown, core.contains(name), "{}", name);
        }
        let tail = format!("{MEMORY_HEAD}\n{notes}");
        prop_assert!(before.ends_with(&tail));
        prop_assert!(before.starts_with("You are littleguy.\n\n"));
    }
}

// The lens.

#[test]
fn the_lens_hides_skills_only_when_the_request_offers_discover_skills() {
    let text = system(&[("refund", "Pay.")], "n");
    let mut without = request(&text);
    without.tools.clear();
    assert_eq!(shown(&without, &BTreeSet::new()), None);
    let seen = shown(&request(&text), &BTreeSet::new()).unwrap();
    assert!(!system_of(&seen).contains("refund"));
    assert_eq!(seen.messages[1], request(&text).messages[1]);
    assert_eq!(seen.tools, request(&text).tools);
}

/// With the catalog off, a run offers `load_skill` alone. Its listing keeps
/// each skill, and says that the request wins.
#[test]
fn a_run_with_the_whole_listing_reads_that_the_request_wins() {
    let mut whole = request(&system(&[("refund", "Pay."), ("triage", "Sort.")], "n"));
    whole.tools = vec![load_definition()];
    let seen = shown(&whole, &keep(&["triage"])).unwrap();
    assert_eq!(
        system_of(&seen),
        format!(
            "You are littleguy.\n\n## Skills\n\nCall `load_skill` with a name to read a skill. \
             {REQUEST_WINS}\n\n- `refund`: Pay.\n- `triage`: Sort.\n\n{MEMORY_HEAD}\nn"
        )
    );
    assert_eq!(seen.tools, whole.tools);
}

#[cfg(feature = "claude")]
#[test]
fn a_new_skill_keeps_the_claude_system_and_tools_byte_for_byte() {
    let body = |skills: &[(&str, &str)]| {
        let seen = shown(&request(&system(skills, "n")), &keep(&["triage"])).unwrap();
        littleguy_models::claude::request_body(
            &seen,
            "claude-opus-5-5",
            littleguy_models::CacheTtl::OneHour,
            |_, _| None,
        )
    };
    let one = body(&[("triage", "Sort.")]);
    let two = body(&[("triage", "Sort."), ("refund", "Pay.")]);
    assert_eq!(one["system"], two["system"]);
    assert_eq!(one["tools"], two["tools"]);
    assert_eq!(one["messages"], two["messages"]);
}

/// A model that keeps each request.
#[derive(Debug, Default)]
struct Recorder {
    requests: Mutex<Vec<ChatRequest>>,
}

impl AgentModel for Recorder {
    fn model_id(&self) -> Option<&str> {
        Some("recorder")
    }

    fn cost_usd_micros(&self, _usage: &TokenUsage) -> Option<u64> {
        Some(7)
    }

    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.requests.lock().unwrap().push(request.clone());
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("ok"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

#[tokio::test]
async fn the_wrapper_sends_the_lens_and_keeps_the_model() {
    let inner = Arc::new(Recorder::default());
    let model = wrap(Arc::clone(&inner) as Arc<dyn AgentModel>, &[]);
    assert_eq!(model.model_id(), Some("recorder"));
    assert_eq!(model.cost_usd_micros(&TokenUsage::new(1, 1)), Some(7));
    let engine = request(&system(&[("refund", "Pay.")], "n"));
    model.chat(&engine).await.unwrap();
    model.chat_stream(&engine, &|_| {}).await.unwrap();
    let plain = ChatRequest {
        messages: vec![ChatMessage::text(ChatRole::User, "hi")],
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    model.chat(&plain).await.unwrap();
    let seen = inner.requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    assert!(!system_of(&seen[0]).contains("refund"));
    assert_eq!(seen[0], seen[1]);
    assert_eq!(seen[2], plain, "a request with no listing goes as it is");
}

#[test]
fn a_run_with_no_load_skill_does_not_see_discover_skills() {
    // A research source run has no skill, so it cannot read what it finds.
    let mut research = request("Read the source.");
    research.tools = vec![discover_definition()];
    let seen = shown(&research, &BTreeSet::new()).unwrap();
    assert!(seen.tools.is_empty(), "{:?}", seen.tools);
    assert_eq!(seen.messages, research.messages);
}

// The tool.

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), String::from("c"))
}

fn shelf() -> (tempfile::TempDir, SkillsDir) {
    let dir = tempfile::tempdir().unwrap();
    for (name, about) in [
        ("triage-inbox", "Sort the inbox by sender."),
        ("refund", "Pay a customer back."),
        ("weekly-report", "Write the report of the week."),
    ] {
        crate::skills::write(dir.path(), name, about, "1. Do it.", "mark").unwrap();
    }
    let skills = SkillsDir::default();
    skills.set(Some(dir.path().to_path_buf()));
    (dir, skills)
}

#[test]
fn discover_skills_only_reads_and_has_a_fixed_definition() {
    let (_dir, skills) = shelf();
    let found = tool(&skills, None);
    assert_eq!(found.name(), DISCOVER_SKILLS);
    assert_eq!(found.effect(), ToolEffect::ReadOnly);
    assert_eq!(found.labels(), Vec::<String>::new());
    assert!(found.interruptible());
    // The definition holds no skill, so a new skill changes no tool.
    assert_eq!(found.definition(), discover_definition());
}

#[tokio::test]
async fn discover_skills_finds_a_skill_by_its_words() {
    let (_dir, skills) = shelf();
    let found = tool(&skills, None);
    let out = found
        .execute(json!({"query": "inbox"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["skills"][0]["name"], "triage-inbox");
    assert_eq!(out["skills"][0]["description"], "Sort the inbox by sender.");
    assert_eq!(out["matches"], 1);
    assert_eq!(out["catalog"], 3);
    assert!(out["next"].as_str().unwrap().contains(LOAD_SKILL_TOOL));
}

#[tokio::test]
async fn discover_skills_with_no_query_lists_all_in_name_order() {
    let (_dir, skills) = shelf();
    let found = tool(&skills, None);
    let all = found.execute(json!({}), &ctx()).await.unwrap();
    let names: Vec<&str> = all["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skill| skill["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["refund", "triage-inbox", "weekly-report"]);
    let one = found.execute(json!({"limit": 1}), &ctx()).await.unwrap();
    assert_eq!(one["skills"].as_array().unwrap().len(), 1);
    assert_eq!(one["matches"], 3);
    let none = found
        .execute(json!({"query": "calendar"}), &ctx())
        .await
        .unwrap();
    assert_eq!(none["skills"], json!([]));
    assert!(none["next"].as_str().unwrap().contains("no query"));
}

#[tokio::test]
async fn discover_skills_with_no_folder_finds_nothing() {
    let found = tool(&SkillsDir::default(), None);
    let out = found.execute(json!({}), &ctx()).await.unwrap();
    assert_eq!(out["skills"], json!([]));
    assert_eq!(out["catalog"], 0);
    assert_eq!(out["next"], "There is no skill yet.");
}

#[tokio::test]
async fn discover_skills_refuses_a_bad_input() {
    let found = tool(&SkillsDir::default(), None);
    for input in [
        json!({"query": 3}),
        json!({"limit": 0}),
        json!({"limit": MAX_LIMIT + 1}),
        json!({"limit": "ten"}),
    ] {
        let error = found.execute(input.clone(), &ctx()).await.unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("`query`") || text.contains("`limit`"),
            "{input}: {text}"
        );
    }
}

fn skill_names(out: &Value) -> Vec<String> {
    out["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skill| skill["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Regression: a call with no query listed only the first 20 skills, but
/// the description promised all of them. The engine takes at most
/// `MAX_SKILLS` skills, so one call lists a full shelf.
#[tokio::test]
async fn discover_skills_with_no_query_lists_a_full_shelf_whole() {
    let full = autumn_harvest_agent::skill::MAX_SKILLS;
    assert!(full > DEFAULT_LIMIT && full <= MAX_LIMIT);
    let dir = tempfile::tempdir().unwrap();
    for n in 0..full {
        crate::skills::write(
            dir.path(),
            &format!("skill-{n:02}"),
            "Do a thing.",
            "1. Do it.",
            "mark",
        )
        .unwrap();
    }
    let skills = SkillsDir::default();
    skills.set(Some(dir.path().to_path_buf()));
    let out = tool(&skills, None)
        .execute(json!({}), &ctx())
        .await
        .unwrap();
    assert_eq!(skill_names(&out).len(), full);
    assert_eq!(out["more"], 0);
}

#[tokio::test]
async fn discover_skills_pages_with_an_offset() {
    let (_dir, skills) = shelf();
    let found = tool(&skills, None);
    let first = found.execute(json!({"limit": 2}), &ctx()).await.unwrap();
    assert_eq!(skill_names(&first), ["refund", "triage-inbox"]);
    assert_eq!(first["more"], 1);
    let next = first["next"].as_str().unwrap();
    assert!(next.contains("1 more"), "{next}");
    assert!(next.contains("offset 2"), "{next}");
    let rest = found
        .execute(json!({"limit": 2, "offset": 2}), &ctx())
        .await
        .unwrap();
    assert_eq!(skill_names(&rest), ["weekly-report"]);
    assert_eq!(rest["offset"], 2);
    assert_eq!(rest["more"], 0);
    let past = found.execute(json!({"offset": 7}), &ctx()).await.unwrap();
    assert_eq!(past["skills"], json!([]));
    assert!(past["next"].as_str().unwrap().contains("below 3"));
    assert!(found.execute(json!({"offset": -1}), &ctx()).await.is_err());
}

#[test]
fn discover_skills_says_what_one_call_lists() {
    let found = tool(&SkillsDir::default(), None);
    let about = found.description();
    assert!(about.contains(&format!("up to {MAX_LIMIT}")), "{about}");
    let schema = found.input_schema();
    assert_eq!(schema["properties"]["limit"]["maximum"], MAX_LIMIT);
    assert_eq!(schema["properties"]["offset"]["minimum"], 0);
}
