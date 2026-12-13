//! The `[plan]` section: the plan of an op (ADR
//! `the-harness-fits-the-model`).
//!
//! An op keeps one plan through the `update_plan` tool, and a model
//! wrapper shows it at the tail of each request. It is on by default, as
//! the `op_plan` feature is.

use schemars::JsonSchema;
use serde::Deserialize;

/// Which ops show the plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PlanOps {
    /// Every op that calls a tool.
    #[default]
    All,
    /// Only a tick, and an op that touches a project.
    Project,
}

/// The `[plan]` section as the file holds it.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RawPlan {
    /// Whether an op keeps a plan with `update_plan`. It is on by default.
    /// `false` takes the tool and the plan block away.
    enabled: Option<bool>,
    /// Which ops show the plan: `all` (the default), or `project` for only
    /// a tick and an op that touches a project.
    ops: Option<PlanOps>,
}

/// The plan of an op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanConfig {
    /// Whether an op keeps a plan.
    pub enabled: bool,
    /// Which ops show the plan.
    pub ops: PlanOps,
}

impl Default for PlanConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ops: PlanOps::All,
        }
    }
}

/// The `[plan]` section, with the defaults for its missing keys.
pub(super) fn plan(raw: RawPlan) -> PlanConfig {
    let defaults = PlanConfig::default();
    PlanConfig {
        enabled: raw.enabled.unwrap_or(defaults.enabled),
        ops: raw.ops.unwrap_or(defaults.ops),
    }
}
