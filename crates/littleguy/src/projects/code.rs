//! `run_code` with a `project` (ADR `code-runs-in-the-local-checkout`).
//!
//! [`ProjectCode`] keeps the name `run_code`, so each gate holds it as it
//! holds the engine tool. A call with `project` goes to the [`Place`] that
//! takes that project. A call without one goes to the tool of `[sandbox]`,
//! as before.
//!
//! A place is where the work tree of a project lives: the checkout on this
//! machine ([`super::local`]), or somewhere else. The tool knows no more of it
//! than the trait says.

use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext, ToolEffect};
use littleguy_core::Project;
use serde_json::{Value, json};

use super::{Projects, refuse};

/// The runtimes that each place has.
pub const RUNTIMES: [&str; 4] = ["bash", "sh", "python3", "node"];

/// Where the code of some projects runs.
pub trait Place: Send + Sync {
    /// Whether the code of `project` runs here.
    fn takes(&self, project: &Project) -> bool;

    /// What the model reads about a run here, in the projects `names`.
    fn told(&self, names: &[&str]) -> String;

    /// The longest `timeout_secs` of a run here.
    fn longest_secs(&self) -> u64;

    /// Runs `input`, a call of `run_code`, in `project`. The place checks the
    /// switch of the project for a run that no person watches.
    fn run<'a>(
        &'a self,
        project: &'a Project,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>>;
}

/// The `run_code` tool when a place takes a project.
pub struct ProjectCode {
    inner: Option<Arc<dyn Tool>>,
    projects: Arc<Projects>,
    places: Vec<Box<dyn Place>>,
    description: String,
}

impl std::fmt::Debug for ProjectCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectCode")
            .field("sandbox", &self.inner.is_some())
            .field("places", &self.places.len())
            .finish_non_exhaustive()
    }
}

impl ProjectCode {
    /// The tool, with `inner` for a call without `project`. The first of
    /// `places` that takes a project runs its code.
    #[must_use]
    pub fn new(
        inner: Option<Arc<dyn Tool>>,
        projects: Arc<Projects>,
        places: Vec<Box<dyn Place>>,
    ) -> Self {
        let mut description = inner.as_ref().map_or_else(
            || String::from("Run code in a project."),
            |inner| {
                format!(
                    "{} Without `project`, the call runs as described here.",
                    inner.description()
                )
            },
        );
        for (at, place) in places.iter().enumerate() {
            let names: Vec<&str> = projects
                .config
                .projects
                .iter()
                .filter(|project| place_of(&places, project).is_some_and(|(found, _)| found == at))
                .map(|project| project.name.as_str())
                .collect();
            if !names.is_empty() {
                description.push(' ');
                description.push_str(&place.told(&names));
            }
        }
        let description = projects.told_rules(description);
        Self {
            inner,
            projects,
            places,
            description,
        }
    }

    /// Wraps the tool in an `Arc` for a harness.
    #[must_use]
    pub fn shared(self) -> Arc<dyn Tool> {
        Arc::new(self)
    }
}

/// The first of `places` that takes `project`, with its number.
fn place_of<'a>(places: &'a [Box<dyn Place>], project: &Project) -> Option<(usize, &'a dyn Place)> {
    places
        .iter()
        .enumerate()
        .find(|(_, place)| place.takes(project))
        .map(|(at, place)| (at, place.as_ref()))
}

/// Refuses `input` when it has a field of the sandbox that a run in a project
/// does not take. `place` names where the code would run.
pub(super) fn refuse_fields(
    projects: &Projects,
    input: &Value,
    place: &str,
) -> Result<(), AgentError> {
    for field in ["args", "stdin", "files", "env", "outputs", "workspace"] {
        let given = match &input[field] {
            Value::Null => false,
            Value::Array(items) => !items.is_empty(),
            Value::Object(items) => !items.is_empty(),
            Value::String(text) => !text.is_empty(),
            _ => true,
        };
        if given {
            // The shell mode has no project_edit, so the hint names it only
            // where it is.
            let write = if projects.config.tools == littleguy_core::ProjectTools::Typed {
                "write files with project_edit or with the code"
            } else {
                "write files with the code"
            };
            return Err(refuse(format!(
                "`{field}` does not go to {place}. With `project`, send `runtime`, `code` and \
                 `timeout_secs`, and {write}"
            )));
        }
    }
    Ok(())
}

impl Tool for ProjectCode {
    fn name(&self) -> &str {
        crate::sandbox::TOOL
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        let mut schema = self.inner.as_ref().map_or_else(
            || {
                json!({
                    "type": "object",
                    "properties": {
                        "runtime": {"type": "string", "enum": RUNTIMES},
                        "code": {"type": "string"},
                    },
                    "required": ["project", "runtime", "code"],
                })
            },
            |inner| inner.input_schema(),
        );
        let longest = self.places.iter().map(|place| place.longest_secs()).max();
        if let Some(properties) = schema["properties"].as_object_mut() {
            properties.insert(
                String::from("project"),
                json!({"type": "string", "description": "A project: the code runs in its checkout."}),
            );
            properties.insert(
                String::from("timeout_secs"),
                json!({"type": "integer", "minimum": 1, "maximum": longest,
                       "description": "The wall clock of a run with `project`."}),
            );
        }
        schema
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            let Some(name) = input.get("project").and_then(Value::as_str) else {
                let Some(inner) = &self.inner else {
                    return Err(refuse(
                        "name `project`: without [sandbox], run_code runs only in a project",
                    ));
                };
                return inner.execute(input, ctx).await;
            };
            let project = self.projects.project(name)?;
            let Some((_, place)) = place_of(&self.places, project) else {
                return Err(refuse(format!(
                    "no code runs in the checkout of {name}. The owner turns it on with \
                     [sandbox] in the config, on the backend process, seatbelt or host"
                )));
            };
            place.run(project, input, ctx).await
        })
    }

    fn uses_workspace(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.uses_workspace())
    }

    /// A run in a project can reach the package registries, and it changes
    /// files that outlive it.
    fn effect(&self) -> ToolEffect {
        ToolEffect::External
    }

    /// The output of a run in a project comes from code of the repository.
    /// The mark of outside text looks at the call too, so a call without
    /// `project` does not set it.
    fn labels(&self) -> &[String] {
        static LABELS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        LABELS.get_or_init(|| vec![String::from(labels::UNTRUSTED_INPUT)])
    }
}
