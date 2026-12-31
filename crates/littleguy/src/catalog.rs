//! Tools behind a catalog (ADR `tools-behind-a-catalog`).
//!
//! Each model call sends the core tools and three meta tools. The other
//! tools wait in a [`Catalog`]. The model finds one with `discover_tools`,
//! reads it with `describe_tool`, and calls it with `execute_tool`.
//!
//! The engine reads the effect and the labels from the tool, not from the
//! call. So `execute_tool` cannot run the inner tool itself. A model lens
//! changes only what the provider sees:
//!
//! - It removes each catalog tool from the tool list.
//! - It writes each valid `execute_tool` call in the answer as the inner
//!   call, before the engine reads it. It marks the call id.
//! - It writes each marked call in the history as the `execute_tool` call
//!   that the model sent. It removes each mark.
//!
//! A model can wrap a call twice. The lens removes one extra wrapper when
//! the call then means one thing only ([`call_of`]). The mark says how the
//! model wrapped the call.
//!
//! A refine overlay can guide a catalog tool. The lens then shows the tool
//! in the tool list, with the guidance. The meta tools do not see the
//! request, so the lens notes such tools on each `discover_tools` and
//! `describe_tool` call (issue #273). It removes the note from the history
//! in the same way as a mark.
//!
//! So the next request shows each call exactly as the model sent it. The
//! Claude adapter needs this to replay a thinking block.
//!
//! So the engine checks the inner tool: its effect, its labels, the
//! approval gate and the tick caps. The kernel in
//! `littleguy_core::catalog` decides each rewrite, and Verus proves it.
//!
//! `discover_tools` ranks by the words of the name and the description.
//! With memory on, the mirror of AletheiaDB holds each catalog tool, and
//! the call ranks by the meaning too (ADR `catalogs-search-by-meaning`).

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ContentPart,
    TokenUsage, Tool, ToolContext, ToolDefinition, ToolEffect,
};
use littleguy_core::catalog::{
    self as kernel, CORE_TOOLS, DESCRIBE_TOOL, DISCOVER_TOOLS, EXECUTE_TOOL, IN_TOOL_LIST, Wrapping,
};
use serde_json::{Map, Value, json};

use crate::discover::{Ask, ByMeaning, discover_schema, more_hint};

/// The most characters of one summary.
pub const MAX_SUMMARY_CHARS: usize = 160;

/// One catalog tool.
#[derive(Debug, Clone)]
pub struct Entry {
    /// What the model reads.
    pub definition: ToolDefinition,
    /// What the tool can change.
    pub effect: ToolEffect,
    /// The flow labels of the tool.
    pub labels: Vec<String>,
}

impl Entry {
    /// The name of the tool.
    fn name(&self) -> &str {
        &self.definition.name
    }
}

/// The tools that wait behind the meta tools.
#[derive(Debug, Default)]
pub struct Catalog {
    /// The catalog tools, in the order of the tool list.
    entries: Vec<Entry>,
    /// The core and the kept names. The lens never hides one.
    kept: BTreeSet<String>,
    /// The meaning search of `discover_tools`, once the daemon sets it.
    meaning: OnceLock<ByMeaning>,
}

impl Catalog {
    /// The catalog of `tools`, without the core tools, the meta tools and
    /// the `keep` tools.
    #[must_use]
    pub fn new(tools: &[Arc<dyn Tool>], keep: &[String]) -> Self {
        let kept: BTreeSet<String> = CORE_TOOLS
            .iter()
            .map(|name| (*name).to_owned())
            .chain(keep.iter().cloned())
            .collect();
        let mut seen = BTreeSet::new();
        let entries = tools
            .iter()
            .filter(|tool| !kept.contains(tool.name()) && !kernel::is_meta(tool.name()))
            // The engine runs the first tool of a name. The catalog also keeps
            // only the first tool of a name.
            .filter(|tool| seen.insert(tool.name().to_owned()))
            .map(|tool| Entry {
                definition: tool.definition(),
                effect: tool.effect(),
                labels: tool.labels().to_vec(),
            })
            .collect();
        Self {
            entries,
            kept,
            meaning: OnceLock::new(),
        }
    }

    /// Ranks each search by `meaning` too. The first call wins, so a
    /// catalog keeps one search for its life. A reload builds a new
    /// catalog. Only the mirror of AletheiaDB searches by meaning.
    #[cfg(any(feature = "aletheia", test))]
    pub fn search_by(&self, meaning: ByMeaning) {
        if self.meaning.set(meaning).is_err() {
            tracing::debug!("the catalog already searches by meaning");
        }
    }

    /// The text of each tool for the mirror, by name: its description.
    #[cfg(any(feature = "aletheia", test))]
    #[must_use]
    pub fn records(&self) -> std::collections::BTreeMap<String, String> {
        self.entries
            .iter()
            .map(|entry| {
                (
                    entry.name().to_owned(),
                    entry.definition.description.clone(),
                )
            })
            .collect()
    }

    /// The names, in order.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.entries.iter().map(Entry::name).collect()
    }

    /// Whether `name` is a catalog tool.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// The entry of `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name() == name)
    }

    /// Whether the lens hides `definition` from the provider. A refine
    /// overlay can change the description of a tool. Then the definition
    /// differs from the catalog, and the tool stays in the list.
    fn hides(&self, definition: &ToolDefinition) -> bool {
        let name = definition.name.as_str();
        kernel::hides(
            true,
            self.get(name)
                .is_some_and(|entry| entry.definition == *definition),
            self.kept.contains(name),
            kernel::is_meta(name),
        )
    }

    /// Whether the run knows `name`: a catalog tool or a kept tool.
    fn knows(&self, name: &str) -> bool {
        self.contains(name) || self.kept.contains(name)
    }

    /// `name` in backticks when the run knows it, else "the tool". The
    /// model gives the name. So only a known name goes into a littleguy
    /// message.
    fn quoted(&self, name: &str) -> String {
        if self.knows(name) && crate::tool_name::is_plain(name) {
            format!("`{name}`")
        } else {
            String::from("the tool")
        }
    }

    /// The answer for `name` when it is no catalog tool but can be in the
    /// tool list of the model: a kept tool, a meta tool or an engine tool.
    /// The engine adds its own tools to a run after the daemon builds the
    /// catalog. So the catalog cannot know whether this run has one. `None`
    /// means that no such tool exists.
    fn by_own_name(&self, name: &str) -> Option<String> {
        if self.kept.contains(name) {
            Some(format!(
                "{} is in your tool list. Call it by its own name.",
                self.quoted(name)
            ))
        } else if kernel::is_meta(name) || crate::guard::ENGINE_TOOLS.contains(&name) {
            Some(format!(
                "`{name}` is not a catalog tool. If it is in your tool list, call it by its \
                 own name."
            ))
        } else {
            None
        }
    }

    /// The entries that match `query` by the words or by the meaning, best
    /// first, as [`kernel::fuse`] ranks them. With no meaning search, or
    /// when it fails, the words rank alone.
    pub async fn search(&self, query: &str) -> Vec<&Entry> {
        let meaning = match self.meaning.get() {
            Some(meaning) => meaning.order(query, &self.names(), self.digest()).await,
            None => Vec::new(),
        };
        self.ranked(query, &meaning)
    }

    /// The digest of the name and the description of each tool. The
    /// cache of the meaning search keys its answers by it.
    fn digest(&self) -> u64 {
        crate::fnv::fnv1a(
            &self
                .entries
                .iter()
                .map(|entry| format!("{}\0{}", entry.name(), entry.definition.description))
                .collect::<Vec<_>>()
                .join("\0"),
        )
    }

    /// The entries of [`kernel::fuse`] over `query` and `meaning`.
    fn ranked(&self, query: &str, meaning: &[usize]) -> Vec<&Entry> {
        let items: Vec<(&str, &str)> = self
            .entries
            .iter()
            .map(|entry| (entry.name(), entry.definition.description.as_str()))
            .collect();
        kernel::fuse(query, &items, meaning)
            .into_iter()
            .filter_map(|index| self.entries.get(index))
            .collect()
    }

    /// Whether the catalog has no tool.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The names of `keep` that match no tool of `tools`. A typo in
/// `[tools] catalog_keep` keeps nothing, so the start warns of it.
#[must_use]
pub fn unmatched<'a>(tools: &[Arc<dyn Tool>], keep: &'a [String]) -> Vec<&'a str> {
    keep.iter()
        .map(String::as_str)
        .filter(|name| !tools.iter().any(|tool| tool.name() == *name))
        .collect()
}

/// The first sentence of `description`, at most [`MAX_SUMMARY_CHARS`]
/// characters. A longer sentence ends after a whole word, with `…`.
#[must_use]
pub fn summary(description: &str) -> String {
    let line = description.lines().next().unwrap_or_default().trim();
    let sentence = line.find(". ").map_or(line, |end| &line[..=end]);
    littleguy_core::word_cut::cut(sentence, MAX_SUMMARY_CHARS)
}

/// What `discover_tools` says of a tool that the request also shows.
const LISTED: &str = "This tool is in your tool list. Call it by its own name.";

/// The names that the lens noted on the call `call_id` with `input`: the
/// catalog tools that the request also shows in the tool list. A call with
/// no note gives none, so a key that the model sent has no effect.
fn noted_names<'a>(input: &'a Value, call_id: &str) -> BTreeSet<&'a str> {
    kernel::unnoted(call_id)
        .and_then(|_| input.get(IN_TOOL_LIST)?.as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The error of a meta tool with `message`. A meta tool changes nothing.
fn refuse(message: impl Into<String>) -> AgentError {
    littleguy_core::refusal::refused(message)
}

/// The three meta tools on `catalog`.
#[must_use]
pub fn tools(catalog: &Arc<Catalog>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(Discover {
            catalog: Arc::clone(catalog),
        }),
        Arc::new(Describe {
            catalog: Arc::clone(catalog),
        }),
        Arc::new(Execute {
            catalog: Arc::clone(catalog),
        }),
    ]
}

/// `discover_tools`: find catalog tools by words.
#[derive(Debug)]
struct Discover {
    catalog: Arc<Catalog>,
}

impl Discover {
    async fn run(&self, input: &Value, call_id: &str) -> Result<Value, AgentError> {
        let ask = Ask::parse(input)?;
        let listed = noted_names(input, call_id);
        let found = self.catalog.search(ask.query).await;
        let (start, end) = ask.page(found.len());
        let page = found.get(start..end).unwrap_or_default();
        let tools: Vec<Value> = page
            .iter()
            .map(|entry| {
                // The tool list shows the guidance of the owner. The
                // description of the catalog is the text that it replaced.
                let summary = if listed.contains(entry.name()) {
                    LISTED.to_owned()
                } else {
                    summary(&entry.definition.description)
                };
                json!({
                    "name": entry.name(),
                    "summary": summary,
                    "effect": entry.effect.as_str(),
                })
            })
            .collect();
        let next = if self.catalog.is_empty() {
            String::from("The catalog has no tool yet. Use the tools in your tool list.")
        } else if found.is_empty() {
            format!("No tool matches. Call {DISCOVER_TOOLS} with no query to list all.")
        } else {
            let all_listed =
                !page.is_empty() && page.iter().all(|entry| listed.contains(entry.name()));
            let use_it = if all_listed {
                String::from("Call each tool by its own name.")
            } else {
                format!(
                    "Call {DESCRIBE_TOOL} with a name to read its input schema. \
                     Then call {EXECUTE_TOOL} with the name and the arguments."
                )
            };
            match more_hint(DISCOVER_TOOLS, start, end, found.len()) {
                Some(more) => format!("{more} {use_it}"),
                None => use_it,
            }
        };
        Ok(json!({
            "tools": tools,
            "matches": found.len(),
            "offset": start,
            "more": found.len() - end,
            "catalog": self.catalog.entries.len(),
            "next": next,
        }))
    }
}

impl Tool for Discover {
    fn name(&self) -> &str {
        DISCOVER_TOOLS
    }

    fn description(&self) -> &'static str {
        "Find a tool that is not in your tool list. Many tools are in a catalog. \
         A prompt can name a catalog tool. Give words to find in the name and \
         the description, or say what the tool does. Give no query to list the \
         whole catalog, up to 100 tools a call. The result shows the name, a \
         summary and the effect of each match. When `more` is above 0, call again with the offset that \
         `next` names."
    }

    fn input_schema(&self) -> Value {
        discover_schema("tools")
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move { self.run(&input, &ctx.call_id).await })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    /// A read changes nothing, so a repeat changes nothing (issue #474).
    fn idempotent(&self) -> bool {
        true
    }

    fn interruptible(&self) -> bool {
        true
    }
}

/// `describe_tool`: show one catalog tool.
#[derive(Debug)]
struct Describe {
    catalog: Arc<Catalog>,
}

impl Describe {
    fn run(&self, input: &Value, call_id: &str) -> Result<Value, AgentError> {
        let name = littleguy_core::tool_args::text(input, "name").map_err(refuse)?;
        // The same rule as for a kept tool, below.
        if self.catalog.contains(name) && noted_names(input, call_id).contains(name) {
            return Err(refuse(format!(
                "{} is in your tool list. Call it by its own name.",
                self.catalog.quoted(name)
            )));
        }
        let Some(entry) = self.catalog.get(name) else {
            if let Some(why) = self.catalog.by_own_name(name) {
                return Err(refuse(why));
            }
            return Err(refuse(format!(
                "{} is not in the catalog. Call {DISCOVER_TOOLS} to find a tool.",
                self.catalog.quoted(name)
            )));
        };
        Ok(json!({
            "name": entry.name(),
            "description": entry.definition.description,
            "input_schema": entry.definition.input_schema,
            "effect": entry.effect.as_str(),
            "labels": entry.labels,
            "call": format!(
                "Call {EXECUTE_TOOL} with {{\"name\": \"{}\", \"arguments\": {{...}}}}. \
                 The arguments match the input schema.",
                entry.name()
            ),
        }))
    }
}

impl Tool for Describe {
    fn name(&self) -> &str {
        DESCRIBE_TOOL
    }

    fn description(&self) -> &'static str {
        "Show one catalog tool: its description, its input schema, its effect and \
         its labels. Call it before you call a catalog tool for the first time."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "The name of the tool."},
            },
            "required": ["name"],
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(self.run(&input, &ctx.call_id)))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    /// A read changes nothing, so a repeat changes nothing (issue #474).
    fn idempotent(&self) -> bool {
        true
    }

    fn interruptible(&self) -> bool {
        true
    }
}

/// `execute_tool`: the call that the model makes. The lens unwraps each
/// valid call before the engine reads it. So the engine runs this tool only
/// for a call that the lens did not unwrap, and the tool says why.
#[derive(Debug)]
struct Execute {
    catalog: Arc<Catalog>,
}

impl Execute {
    fn why(&self, input: &Value) -> AgentError {
        let Some(name) = input.get("name").and_then(Value::as_str) else {
            return refuse("`name` must be text: the name of a catalog tool");
        };
        if name == EXECUTE_TOOL {
            // The lens takes one extra wrapper off. This call has another
            // form, so the message says what `name` must hold.
            return refuse(format!(
                "`name` must be the catalog tool to call, not `{EXECUTE_TOOL}`. \
                 Give the input of that tool in `arguments`."
            ));
        }
        if !self.catalog.contains(name) {
            // The model gives the name, so the message does not repeat an
            // unknown one.
            return refuse(self.catalog.by_own_name(name).unwrap_or_else(|| {
                format!(
                    "the catalog has no tool of that name. Call {DISCOVER_TOOLS} to find a tool."
                )
            }));
        }
        if !matches!(input.get("arguments"), Some(Value::Object(_))) {
            return refuse("`arguments` must be a JSON object. Give {} for no arguments.");
        }
        if exact(input).is_none() {
            return refuse("give only `name` and `arguments`");
        }
        refuse(format!(
            "this run cannot use {} through {EXECUTE_TOOL}. If it is in your \
             tool list, call it by its own name.",
            self.catalog.quoted(name)
        ))
    }
}

impl Tool for Execute {
    fn name(&self) -> &str {
        EXECUTE_TOOL
    }

    fn description(&self) -> &'static str {
        "Call one catalog tool. Give its name. Give its arguments as an object \
         that matches its input schema. The rules of the tool apply: an \
         approval, a cap or a refusal. They are the same as for a call by name."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "The name of the catalog tool."},
                "arguments": {
                    "type": "object",
                    "description": "The input of the tool, as its input schema says. Give {} for no input.",
                },
            },
            "required": ["name", "arguments"],
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(Err(self.why(&input))))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn interruptible(&self) -> bool {
        true
    }
}

/// The inner name and arguments of an `execute_tool` input in the exact
/// form: the keys `name` and `arguments` only, and `arguments` an object.
/// The lens can then write the same input back into the history. `None`
/// means another form.
fn exact(input: &Value) -> Option<(&str, &Map<String, Value>)> {
    exact_keys(input.as_object()?)
}

/// [`exact`] of the keys of an input.
fn exact_keys(input: &Map<String, Value>) -> Option<(&str, &Map<String, Value>)> {
    if input.len() != 2 {
        return None;
    }
    let name = input.get("name")?.as_str()?;
    let arguments = input.get("arguments")?.as_object()?;
    Some((name, arguments))
}

/// The keywords of a JSON Schema that can add a property which
/// `properties` does not name.
const OPEN_KEYWORDS: [&str; 6] = [
    "$ref",
    "allOf",
    "anyOf",
    "oneOf",
    "patternProperties",
    "additionalProperties",
];

/// Whether `{name, arguments}` is no input of a tool with `schema`: the
/// schema lists its properties, `arguments` is not one of them, and no
/// keyword can add one.
///
/// JSON Schema lets an input hold a property that the list does not name,
/// unless `additionalProperties` is false. Few MCP servers set it. So with
/// no such rule, `name` must be missing from the list too. An input of two
/// keys that the tool does not know is a wrapper. An input with a known
/// `name` can be real, so the lens keeps it.
fn closed(schema: &Value) -> bool {
    let strict = schema.get("additionalProperties") == Some(&Value::Bool(false));
    schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|properties| {
            !properties.contains_key("arguments") && (strict || !properties.contains_key("name"))
        })
        && OPEN_KEYWORDS.iter().all(|key| {
            schema
                .get(*key)
                .is_none_or(|value| *value == Value::Bool(false))
        })
}

/// The call that an `execute_tool` input means: the tool, its arguments and
/// the wrapping. `None` means that the input does not have the exact form.
///
/// The lens takes off one extra wrapper, as [`kernel::peels`] decides. The
/// schema of the tool in `catalog` says whether `{name, arguments}` can be
/// a real input.
fn call_of<'a>(
    input: &'a Value,
    catalog: &Catalog,
) -> Option<(&'a str, &'a Map<String, Value>, Wrapping)> {
    let (name, arguments) = exact(input)?;
    let Some((inner, inner_arguments)) = exact_keys(arguments) else {
        return Some((name, arguments, Wrapping::Once));
    };
    let wrapper = name == EXECUTE_TOOL;
    let takes_none = catalog
        .get(name)
        .is_some_and(|entry| closed(&entry.definition.input_schema));
    if !kernel::peels(true, true, wrapper, inner == name, takes_none) {
        return Some((name, arguments, Wrapping::Once));
    }
    let wrapping = if wrapper {
        Wrapping::Twice
    } else {
        Wrapping::Repeated
    };
    Some((inner, inner_arguments, wrapping))
}

/// The `execute_tool` input that the model sent for the call of `name` with
/// `arguments`. The inverse of [`call_of`].
fn wrapped(name: &str, arguments: &Value, wrapping: Wrapping) -> Value {
    let once = json!({"name": name, "arguments": arguments});
    match wrapping {
        Wrapping::Once => once,
        Wrapping::Twice => json!({"name": EXECUTE_TOOL, "arguments": once}),
        Wrapping::Repeated => json!({"name": name, "arguments": once}),
    }
}

/// Whether `tools` offers the three meta tools.
#[must_use]
pub fn lens_on(tools: &[ToolDefinition]) -> bool {
    kernel::META_TOOLS
        .iter()
        .all(|meta| tools.iter().any(|tool| tool.name == *meta))
}

/// The names that the lens hides from `request`.
fn hidden<'a>(request: &'a ChatRequest, catalog: &Catalog) -> BTreeSet<&'a str> {
    if !lens_on(&request.tools) {
        return BTreeSet::new();
    }
    request
        .tools
        .iter()
        .filter(|tool| catalog.hides(tool))
        .map(|tool| tool.name.as_str())
        .collect()
}

/// The catalog tools that the lens shows in the tool list of `request`: an
/// overlay guides each one. Empty with the lens off.
fn guided<'a>(request: &'a ChatRequest, catalog: &Catalog) -> BTreeSet<&'a str> {
    if !lens_on(&request.tools) {
        return BTreeSet::new();
    }
    request
        .tools
        .iter()
        .filter(|tool| catalog.contains(&tool.name) && !catalog.hides(tool))
        .map(|tool| tool.name.as_str())
        .collect()
}

/// `part` with the `guided` names that concern it, when it is a
/// `discover_tools` or a `describe_tool` call. Each other part stays. So
/// does a call that already has the key, because the history must show it
/// as the model sent it.
fn note_part(part: ContentPart, guided: &BTreeSet<&str>) -> ContentPart {
    let ContentPart::ToolCall {
        id,
        name,
        arguments: Value::Object(mut input),
    } = part
    else {
        return part;
    };
    let names: Vec<&str> = match name.as_str() {
        DISCOVER_TOOLS => guided.iter().copied().collect(),
        DESCRIBE_TOOL => input
            .get("name")
            .and_then(Value::as_str)
            .and_then(|asked| guided.get(asked).copied())
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    let id = if names.is_empty() || input.contains_key(IN_TOOL_LIST) {
        id
    } else {
        input.insert(IN_TOOL_LIST.to_owned(), json!(names));
        kernel::noted(&id)
    };
    ContentPart::ToolCall {
        id,
        name,
        arguments: Value::Object(input),
    }
}

/// `input` without the note of the lens.
fn without_note(input: &Value) -> Value {
    input.as_object().map_or_else(
        || input.clone(),
        |input| {
            input
                .iter()
                .filter(|(key, _)| *key != IN_TOOL_LIST)
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        },
    )
}

/// `part` as the provider sees it. A marked call becomes the
/// `execute_tool` call that the model sent. A noted call loses its note. A
/// marked or a noted result loses the mark. Each other part stays.
fn shown_part(part: &ContentPart) -> Option<ContentPart> {
    match part {
        ContentPart::ToolCall {
            id,
            name,
            arguments,
        } => kernel::unmarked(id)
            .map(|(id, wrapping)| ContentPart::ToolCall {
                id: id.to_owned(),
                name: EXECUTE_TOOL.to_owned(),
                arguments: wrapped(name, arguments, wrapping),
            })
            .or_else(|| {
                kernel::unnoted(id).map(|id| ContentPart::ToolCall {
                    id: id.to_owned(),
                    name: name.clone(),
                    arguments: without_note(arguments),
                })
            }),
        ContentPart::ToolResult {
            tool_call_id,
            content,
        } => kernel::unmarked(tool_call_id)
            .map(|(id, _)| id)
            .or_else(|| kernel::unnoted(tool_call_id))
            .map(|id| ContentPart::ToolResult {
                tool_call_id: id.to_owned(),
                content: content.clone(),
            }),
        ContentPart::Text(_) => None,
    }
}

/// `request` as the provider sees it, or `None` when nothing changes. The
/// rewrite is a pure function of `request`, so the provider cache stays
/// valid. The marks come off even with the lens off, so the provider never
/// sees one.
#[must_use]
pub fn shown(request: &ChatRequest, catalog: &Catalog) -> Option<ChatRequest> {
    let hidden = hidden(request, catalog);
    let tools: Vec<ToolDefinition> = request
        .tools
        .iter()
        .filter(|tool| !hidden.contains(tool.name.as_str()))
        .cloned()
        .collect();
    let mut changed = !hidden.is_empty();
    let messages: Vec<ChatMessage> = request
        .messages
        .iter()
        .map(|message| ChatMessage {
            role: message.role,
            content: message
                .content
                .iter()
                .map(|part| {
                    shown_part(part).map_or_else(
                        || part.clone(),
                        |seen| {
                            changed = true;
                            seen
                        },
                    )
                })
                .collect(),
        })
        .collect();
    changed.then(|| crate::request_parts::with_parts(request, messages, tools))
}

/// `part` as the engine reads it: an exact `execute_tool` call of a hidden,
/// offered tool becomes the call of that tool, with a marked id. So does
/// such a call with one extra wrapper ([`call_of`]). Each other part stays.
fn unwrap_part(
    part: ContentPart,
    catalog: &Catalog,
    lens: bool,
    offered: &BTreeSet<&str>,
    hidden: &BTreeSet<&str>,
) -> ContentPart {
    let ContentPart::ToolCall {
        id,
        name,
        arguments: input,
    } = part
    else {
        return part;
    };
    if name == EXECUTE_TOOL {
        let form = call_of(&input, catalog);
        let inner = form.map_or("", |(inner, ..)| inner);
        if kernel::unwraps(
            lens,
            offered.contains(inner),
            hidden.contains(inner),
            form.is_some(),
        ) && let Some((inner, arguments, wrapping)) = form
        {
            return ContentPart::ToolCall {
                id: kernel::marked(&id, wrapping),
                name: inner.to_owned(),
                arguments: Value::Object(arguments.clone()),
            };
        }
    }
    ContentPart::ToolCall {
        id,
        name,
        arguments: input,
    }
}

/// `content` of an answer to `request`, with each valid `execute_tool` call
/// unwrapped. A meta call that a guided tool concerns gets its note.
/// `request` is the request of the engine, so it offers each tool of the
/// run.
#[must_use]
pub fn unwrapped(
    content: Vec<ContentPart>,
    request: &ChatRequest,
    catalog: &Catalog,
) -> Vec<ContentPart> {
    let lens = lens_on(&request.tools);
    let offered: BTreeSet<&str> = request
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    let hidden = hidden(request, catalog);
    let guided = guided(request, catalog);
    content
        .into_iter()
        .map(|part| note_part(unwrap_part(part, catalog, lens, &offered, &hidden), &guided))
        .collect()
}

/// `model` behind the lens of `catalog`. With no catalog, the lens hides
/// and unwraps nothing. It still restores a marked history, because a
/// reload can turn the catalog off after a run used it.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, catalog: Option<Arc<Catalog>>) -> Arc<dyn AgentModel> {
    Arc::new(Lens {
        inner: model,
        catalog: catalog.unwrap_or_default(),
    })
}

/// A model that sees the catalog through the meta tools.
#[derive(Debug)]
struct Lens {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The tools that the lens hides.
    catalog: Arc<Catalog>,
}

impl Lens {
    /// The answer of the engine: `response` with each valid call unwrapped.
    fn answer(&self, response: ChatResponse, request: &ChatRequest) -> ChatResponse {
        ChatResponse {
            content: unwrapped(response.content, request, &self.catalog),
            ..response
        }
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Lens {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let response = match shown(request, &self.catalog) {
                Some(seen) => self.inner.chat(&seen).await,
                None => self.inner.chat(request).await,
            }?;
            Ok(self.answer(response, request))
        })
    }

    fn model_id(&self) -> Option<&str> {
        self.inner.model_id()
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.inner.cost_usd_micros(usage)
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let response = match shown(request, &self.catalog) {
                Some(seen) => self.inner.chat_stream(&seen, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }?;
            Ok(self.answer(response, request))
        })
    }
}

#[cfg(test)]
mod tests;
