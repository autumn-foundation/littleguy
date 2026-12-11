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
//! So the next request shows each call exactly as the model sent it. The
//! Claude adapter needs this to replay a thinking block.
//!
//! So the engine checks the inner tool: its effect, its labels, the
//! approval gate and the tick caps. The kernel in
//! `littleguy_core::catalog` decides each rewrite, and Verus proves it.

use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ContentPart,
    ErrorKind, TokenUsage, Tool, ToolContext, ToolDefinition, ToolEffect,
};
use littleguy_core::catalog::{
    self as kernel, CORE_TOOLS, DESCRIBE_TOOL, DISCOVER_TOOLS, EXECUTE_TOOL,
};
use serde_json::{Map, Value, json};

/// The default number of matches of `discover_tools`.
pub const DEFAULT_LIMIT: usize = 20;

/// The most matches of one `discover_tools` call.
pub const MAX_LIMIT: usize = 100;

/// The fewest characters of a query word that matches a description.
pub const MIN_TEXT_WORD: usize = 3;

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
        Self { entries, kept }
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

    /// The entries that match `query`, best first. A word in the name
    /// counts two, and a word in the description counts one. A word of one
    /// or two letters matches only a name, because most descriptions hold
    /// it. A query with no word matches each entry, in order.
    #[must_use]
    pub fn find(&self, query: &str) -> Vec<&Entry> {
        let words: Vec<String> = query
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return self.entries.iter().collect();
        }
        let mut scored: Vec<(usize, &Entry)> = self
            .entries
            .iter()
            .map(|entry| {
                let name = entry.name().to_lowercase();
                let text = entry.definition.description.to_lowercase();
                let score = words
                    .iter()
                    .map(|word| {
                        2 * usize::from(name.contains(word.as_str()))
                            + usize::from(
                                word.chars().count() >= MIN_TEXT_WORD
                                    && text.contains(word.as_str()),
                            )
                    })
                    .sum();
                (score, entry)
            })
            .filter(|(score, _)| *score > 0)
            .collect();
        // A stable sort keeps the list order between equal scores.
        scored.sort_by_key(|scored| std::cmp::Reverse(scored.0));
        scored.into_iter().map(|(_, entry)| entry).collect()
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
/// characters.
#[must_use]
pub fn summary(description: &str) -> String {
    let line = description.lines().next().unwrap_or_default().trim();
    let sentence = line.find(". ").map_or(line, |end| &line[..=end]);
    sentence.chars().take(MAX_SUMMARY_CHARS).collect()
}

/// A tool error with `message`.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The text field `key` of `input`, when it is there.
fn text_field<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, AgentError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(refuse(format!("`{key}` must be text"))),
    }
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
    fn run(&self, input: &Value) -> Result<Value, AgentError> {
        let query = text_field(input, "query")?.unwrap_or_default();
        let limit = match input.get("limit") {
            None | Some(Value::Null) => DEFAULT_LIMIT,
            Some(value) => value
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| refuse(format!("`limit` must be from 1 to {MAX_LIMIT}")))?,
        };
        let found = self.catalog.find(query);
        let tools: Vec<Value> = found
            .iter()
            .take(limit)
            .map(|entry| {
                json!({
                    "name": entry.name(),
                    "summary": summary(&entry.definition.description),
                    "effect": entry.effect.as_str(),
                })
            })
            .collect();
        let next = if found.is_empty() {
            format!("No tool matches. Call {DISCOVER_TOOLS} with no query to list all.")
        } else {
            format!(
                "Call {DESCRIBE_TOOL} with a name to read its input schema. \
                 Then call {EXECUTE_TOOL} with the name and the arguments."
            )
        };
        Ok(json!({
            "tools": tools,
            "matches": found.len(),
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
         the description. Give no query to list all tools. The result shows the \
         name, a summary and the effect of each match."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Words to find. Give no query to list all tools.",
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LIMIT,
                    "description": "The most matches to return. The default is 20.",
                },
            },
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(self.run(&input)))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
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
    fn run(&self, input: &Value) -> Result<Value, AgentError> {
        let name = text_field(input, "name")?.ok_or_else(|| refuse("`name` must be text"))?;
        let Some(entry) = self.catalog.get(name) else {
            if self.catalog.kept.contains(name) {
                return Err(refuse(format!(
                    "{} is in your tool list. Call it by its own name.",
                    self.catalog.quoted(name)
                )));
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
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(self.run(&input)))
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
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
        if kernel::is_meta(name) {
            return refuse(format!("call `{name}` by its own name"));
        }
        if self.catalog.kept.contains(name) {
            return refuse(format!(
                "{} is in your tool list. Call it by its own name.",
                self.catalog.quoted(name)
            ));
        }
        if !self.catalog.contains(name) {
            return refuse(format!(
                "the catalog has no tool {}. Call {DISCOVER_TOOLS} to find a tool.",
                self.catalog.quoted(name)
            ));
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
    let object = input.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let name = object.get("name")?.as_str()?;
    let arguments = object.get("arguments")?.as_object()?;
    Some((name, arguments))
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

/// `part` as the provider sees it. A marked call becomes the
/// `execute_tool` call that the model sent. A marked result loses the
/// mark. Each other part stays.
fn shown_part(part: &ContentPart) -> Option<ContentPart> {
    match part {
        ContentPart::ToolCall {
            id,
            name,
            arguments,
        } => kernel::unmarked(id).map(|id| ContentPart::ToolCall {
            id: id.to_owned(),
            name: EXECUTE_TOOL.to_owned(),
            arguments: json!({"name": name, "arguments": arguments}),
        }),
        ContentPart::ToolResult {
            tool_call_id,
            content,
        } => kernel::unmarked(tool_call_id).map(|id| ContentPart::ToolResult {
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
    changed.then(|| ChatRequest {
        messages,
        tools,
        ..request.clone()
    })
}

/// `part` as the engine reads it: an exact `execute_tool` call of a hidden,
/// offered tool becomes the call of that tool, with a marked id. Each
/// other part stays.
fn unwrap_part(
    part: ContentPart,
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
        let form = exact(&input);
        let inner = form.map_or("", |(inner, _)| inner);
        if kernel::unwraps(
            lens,
            offered.contains(inner),
            hidden.contains(inner),
            form.is_some(),
        ) && let Some((inner, arguments)) = form
        {
            return ContentPart::ToolCall {
                id: kernel::marked(&id),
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
/// unwrapped. `request` is the request of the engine, so it offers each
/// tool of the run.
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
    content
        .into_iter()
        .map(|part| unwrap_part(part, lens, &offered, &hidden))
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
