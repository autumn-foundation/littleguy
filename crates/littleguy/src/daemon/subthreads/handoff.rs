//! The hint of a heartbeat with more than one due goal (ADR
//! `a-heartbeat-hands-goals-to-threads`).
//!
//! A heartbeat works on its due goals one after the other. The main chat has
//! `threads`, so it can give a long goal to a side thread and go on. Nothing
//! told it so at the time that matters. [`Handoff`] wraps `list_plans`, where
//! each heartbeat reads its work, and says it there.
//!
//! The hint is fixed text of `lg`. It holds no word of a goal, so text from
//! outside cannot change it.

use std::sync::Arc;

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext};
use littleguy_core::Config;
use serde_json::{Value, json};

use crate::ticks::Watched;

/// The tool that a heartbeat reads its work with.
const LIST_PLANS: &str = "list_plans";

/// The field of the answer that holds the hint.
pub const FIELD: &str = "side_threads";

/// The fewest due goals that get the hint. One goal has nothing to run
/// beside it.
const SEVERAL: usize = 2;

/// The hint for `config`. With `reports`, the end of a turn of a thread
/// wakes the main chat.
fn hint(config: &Config, reports: bool) -> String {
    let mut text = String::from(
        "More than one goal is due. Check the small ones here. Give each goal that takes many \
         steps to a side thread of its own, with `threads` and the action `open`, so that they \
         run at the same time. The thread does not see this chat: name the goal and its id, what \
         you know, and what to give back. When a note of the goal names a side thread already, \
         open no second one: let it work, or write to it with the action `message`. Then record \
         the number of the thread with plan action goal_progress, so that the next heartbeat \
         knows who has the goal.",
    );
    text.push_str(if reports {
        " Do not wait for a thread: its report wakes you."
    } else {
        " Do not wait for a thread: a later heartbeat reads it with `read_thread`."
    });
    if cfg!(feature = "catalog") && config.tools.catalog_on() {
        text.push_str(
            " If `threads` is not in your tool list, read it with `describe_tool`, then call it \
             with `execute_tool`.",
        );
    }
    let shared = one_writer(config);
    if !shared.is_empty() {
        text.push_str(" Only one conversation at a time can write in the project ");
        text.push_str(&shared.join(" or "));
        text.push_str(", so keep all goals that change the same one of these together.");
    }
    text
}

/// The projects of `config` with one work tree for all conversations, as
/// the hint names them (ADR `a-project-runs-on-its-own-sprite`).
fn one_writer(config: &Config) -> Vec<String> {
    let projects = config.projects.iter().flat_map(|all| &all.projects);
    projects
        .filter(|project| project.sprite)
        .map(|project| format!("`{}`", project.name))
        .collect()
}

/// Whether `answer`, an answer of `list_plans`, is work to share out: more
/// than one due goal, and no due wake.
///
/// A due wake means that the tick came for the wake, such as the report of a
/// thread. The heartbeat takes the goals.
fn shares(answer: &Value) -> bool {
    let due = |name: &str| {
        let rows = answer[name].as_array().into_iter().flatten();
        rows.filter(|row| row["due"] == json!(true)).count()
    };
    due("goals") >= SEVERAL && due("wakes") == 0
}

/// `list_plans` of the main chat, with the hint for an unattended run.
#[derive(Debug)]
pub struct Handoff {
    inner: Arc<dyn Tool>,
    watched: Arc<Watched>,
    hint: String,
}

impl Handoff {
    /// `tool` with the hint of `config`, when it is `list_plans`. Each other
    /// tool stays as it is. `watched` says which runs a person watches.
    #[must_use]
    pub fn wrap(
        tool: Arc<dyn Tool>,
        config: &Config,
        reports: bool,
        watched: &Arc<Watched>,
    ) -> Arc<dyn Tool> {
        if tool.name() != LIST_PLANS {
            return tool;
        }
        Arc::new(Self {
            inner: tool,
            watched: Arc::clone(watched),
            hint: hint(config, reports),
        })
    }

    /// Adds the hint to `answer` when no person watches the run of `ctx`
    /// and the answer has work to share out.
    fn add(&self, answer: &mut Value, ctx: &ToolContext) {
        if self.watched.holds(ctx.run_id.as_str()) || !shares(answer) {
            return;
        }
        if let Some(fields) = answer.as_object_mut() {
            fields.insert(String::from(FIELD), json!(self.hint));
        }
    }
}

impl Tool for Handoff {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            let mut answer = self.inner.execute(input, ctx).await?;
            self.add(&mut answer, ctx);
            Ok(answer)
        })
    }

    fn execute_effect<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        Box::pin(async move {
            let mut done = self.inner.execute_effect(input, ctx).await?;
            self.add(&mut done.output, ctx);
            Ok(done)
        })
    }

    fn reconcile<'a>(
        &'a self,
        input: Value,
        capture: Option<&'a Classified>,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        self.inner.reconcile(input, capture, ctx)
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.inner.compensate(token, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(due: &[bool]) -> Value {
        due.iter().map(|due| json!({"due": due})).collect()
    }

    #[test]
    fn only_several_due_goals_with_no_due_wake_are_shared() {
        let shared = |goals: &[bool], wakes: &[bool]| {
            shares(&json!({"goals": rows(goals), "wakes": rows(wakes)}))
        };
        assert!(shared(&[true, true], &[]));
        assert!(shared(&[true, false, true], &[false]));
        assert!(!shared(&[], &[]));
        assert!(!shared(&[true, false], &[]));
        assert!(!shared(&[true, true], &[true]), "the tick is for the wake");
        // One item that the call read in full is no list.
        assert!(!shares(&json!({"goal": {"due": true}})));
    }

    #[test]
    fn the_hint_names_the_projects_with_one_writer() {
        let config = |text: &str| Config::parse(&format!("owner = \"mark\"\n{text}")).unwrap();
        let plain = hint(&config("[tools]\ncatalog = false"), true);
        assert!(!plain.contains("Only one conversation"), "{plain}");
        assert!(!plain.contains("execute_tool"), "{plain}");
        assert!(plain.contains("its report wakes you"), "{plain}");
        let quiet = hint(&config("[tools]\ncatalog = false"), false);
        assert!(quiet.contains("read_thread"), "{quiet}");
        let with_app = |sprite| {
            let mut config = config("");
            config.projects = Some(projects(sprite));
            hint(&config, true)
        };
        let named = with_app(true);
        assert!(named.contains("write in the project `app`,"), "{named}");
        assert_eq!(named.contains("execute_tool"), cfg!(feature = "catalog"));
        assert!(!with_app(false).contains("Only one conversation"));
    }

    fn projects(sprite: bool) -> littleguy_core::ProjectsConfig {
        littleguy_core::ProjectsConfig {
            mutants: littleguy_core::MutantsConfig::default(),
            review: littleguy_core::ReviewConfig::default(),
            dir: None,
            git_url: String::from("http://127.0.0.1:9/git"),
            agent: None,
            git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
            tools: littleguy_core::ProjectTools::Typed,
            projects: vec![littleguy_core::Project {
                name: String::from("app"),
                integration: String::from("github"),
                repo: String::from("acme/app"),
                base: None,
                unattended: true,
                ready_prs: false,
                sprite,
            }],
        }
    }
}
