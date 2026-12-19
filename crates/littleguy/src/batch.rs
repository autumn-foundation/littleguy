//! The unattended calls of the assistant over the batch API of OpenRouter,
//! at about half the price (ADR `unhurried-turns-go-by-batch`).
//!
//! With `[model] batch = "unattended"`, the harness holds a second model
//! under the name [`BATCH_MODEL`]. Each heartbeat tick, each reflection and
//! each memory pass runs on it. The council votes by batch too, its
//! members at the same time. A chat, the brief and a booked wake keep the
//! live model, because a person waits for them or set their time.
//!
//! The daemon runs one op at a time, so a tick that waits for a batch holds
//! back the next job. The serve loop raises the pace of the agent for each
//! job of a person, and a waiting call then goes live at once.

use std::sync::Arc;

use autumn_harvest_agent::AgentModel;

/// The harness name of the batch model.
pub const BATCH_MODEL: &str = "batch";

/// The harness name of the tick model, from `[model] tick_name` (ADR
/// `a-tick-runs-on-a-cheaper-model`).
#[cfg(feature = "tick-model")]
pub const TICK_MODEL: &str = "tick";

/// The harness name of the unattended calls, or `None` for the live model.
/// Batches win over the tick model, since the batches name it.
const fn unattended_name(batch: bool, tick: bool) -> Option<&'static str> {
    match littleguy_core::tick_model::pick(batch, tick) {
        littleguy_core::tick_model::BATCH => Some(BATCH_MODEL),
        #[cfg(feature = "tick-model")]
        littleguy_core::tick_model::TICK => Some(TICK_MODEL),
        _ => None,
    }
}

/// The models of one harness: the live model, and the batch model when
/// the owner turned it on.
#[derive(Debug, Clone)]
pub struct Models {
    /// The model of every call that a person waits for.
    pub main: Arc<dyn AgentModel>,
    /// The model of the unattended calls, under [`BATCH_MODEL`].
    pub batch: Option<Arc<dyn AgentModel>>,
    /// The cheaper model of the unattended calls, under [`TICK_MODEL`],
    /// when the owner names one and batches are off.
    #[cfg(feature = "tick-model")]
    pub tick: Option<Arc<dyn AgentModel>>,
    /// The window of the live model, when it is known (ADR
    /// `the-window-of-the-model-bounds-the-op`). It sets the request cap
    /// when the config sets none.
    pub window: Option<crate::window::Window>,
}

impl Models {
    /// The harness model name of the unattended calls, or `None` for the
    /// live model.
    #[must_use]
    pub const fn unattended(&self) -> Option<&'static str> {
        #[cfg(feature = "tick-model")]
        let tick = self.tick.is_some();
        #[cfg(not(feature = "tick-model"))]
        let tick = false;
        unattended_name(self.batch.is_some(), tick)
    }

    /// The models that the harness holds under a name, beside the live
    /// model: the batch model and the tick model, when each is on.
    #[must_use]
    pub fn named(&self) -> Vec<(&'static str, &Arc<dyn AgentModel>)> {
        let mut named = Vec::new();
        #[cfg(feature = "tick-model")]
        if let Some(tick) = &self.tick {
            named.push((TICK_MODEL, tick));
        }
        if let Some(batch) = &self.batch {
            named.push((BATCH_MODEL, batch));
        }
        named
    }
}

/// What the batch model of an agent needs from the start: its live model
/// and its wait budget. The daemon adds the book and the pace.
#[cfg(feature = "batch")]
#[derive(Debug, Clone)]
pub struct Plan {
    /// The OpenRouter model that the batches name, and the live fallback.
    pub live: littleguy_models::OpenAiModel,
    /// The model of the council, when `[model] council_name` names one.
    /// `None` takes [`Self::live`].
    pub council: Option<littleguy_models::OpenAiModel>,
    /// The wait budget of one tick, in minutes.
    pub minutes: u32,
}

#[cfg(feature = "batch")]
impl Plan {
    /// The batch model of this plan, with its book and its pace.
    ///
    /// # Errors
    ///
    /// Returns an error when the live model is not an OpenRouter model.
    pub fn model(
        &self,
        book: Arc<dyn littleguy_core::batch_wait::BatchBook>,
        pace: Arc<littleguy_models::Pace>,
    ) -> anyhow::Result<Arc<dyn AgentModel>> {
        // Each call gets a span and its metrics, as a live call does (ADR
        // `opentelemetry`).
        let model: Arc<dyn AgentModel> = Arc::new(littleguy_models::BatchModel::new(
            self.live.clone(),
            book,
            pace,
            self.minutes,
        )?);
        Ok(crate::telemetry::SpannedModel::wrap(model, "openrouter"))
    }

    /// The batch model of the council. The council calls its model outside
    /// the engine, with no retry, so one call waits the whole budget. Its
    /// members share the budget: they vote on one brief.
    ///
    /// # Errors
    ///
    /// Returns an error when the model is not an OpenRouter model.
    pub fn council_model(
        &self,
        book: Arc<dyn littleguy_core::batch_wait::BatchBook>,
        pace: Arc<littleguy_models::Pace>,
    ) -> anyhow::Result<Arc<dyn AgentModel>> {
        let live = self.council.clone().unwrap_or_else(|| self.live.clone());
        let model: Arc<dyn AgentModel> =
            Arc::new(littleguy_models::BatchModel::new(live, book, pace, self.minutes)?.unsliced());
        Ok(crate::telemetry::SpannedModel::wrap(model, "openrouter"))
    }
}

/// No plan: this build has no `batch` feature, so no value exists.
#[cfg(not(feature = "batch"))]
#[derive(Debug, Clone, Copy)]
pub enum Plan {}

/// The batch parts of a daemon: the plan from the start, the pace that the
/// serve loop raises, and the council model of the last assembly.
#[derive(Debug, Default)]
pub struct Batching {
    /// The plan, when the owner turned batches on.
    #[cfg(feature = "batch")]
    plan: Option<Plan>,
    /// The pace of the unattended calls. The serve loop raises it for each
    /// job of a person.
    #[cfg(feature = "batch")]
    pub pace: Arc<littleguy_models::Pace>,
    /// The batch model of the council, built at each assembly.
    #[cfg(feature = "batch")]
    pub council: Option<Arc<dyn AgentModel>>,
    /// The tick model, when `[model] tick_name` names one (ADR
    /// `a-tick-runs-on-a-cheaper-model`).
    #[cfg(feature = "tick-model")]
    tick: Option<Arc<dyn AgentModel>>,
}

impl Batching {
    /// The batch parts of `plan`.
    #[cfg(feature = "batch")]
    #[must_use]
    pub fn new(plan: Option<Plan>) -> Self {
        Self {
            plan,
            ..Self::default()
        }
    }

    /// No batch parts: this build has no `batch` feature, so `plan` is
    /// always `None`.
    #[cfg(not(feature = "batch"))]
    #[must_use]
    pub const fn new(_plan: Option<Plan>) -> Self {
        Self {
            #[cfg(feature = "tick-model")]
            tick: None,
        }
    }

    /// These parts with the tick model `tick`, when the owner names one.
    #[cfg(feature = "tick-model")]
    #[must_use]
    pub fn with_tick(mut self, tick: Option<Arc<dyn AgentModel>>) -> Self {
        self.tick = tick;
        self
    }

    /// Whether the owner names a tick model.
    #[cfg(feature = "tick-model")]
    const fn ticks(&self) -> bool {
        self.tick.is_some()
    }

    /// No tick model: this build has no `tick-model` feature.
    #[cfg(not(feature = "tick-model"))]
    #[expect(clippy::unused_self, reason = "the tick-model build reads its model")]
    const fn ticks(&self) -> bool {
        false
    }

    /// The harness model name of the unattended calls, or `None` for the
    /// live model.
    #[cfg(feature = "batch")]
    #[must_use]
    pub const fn unattended(&self) -> Option<&'static str> {
        unattended_name(self.plan.is_some(), self.ticks())
    }

    /// No batch model: this build has no `batch` feature. The tick model
    /// still takes the unattended calls when the owner names one.
    #[cfg(not(feature = "batch"))]
    #[must_use]
    pub const fn unattended(&self) -> Option<&'static str> {
        unattended_name(false, self.ticks())
    }

    /// The models of one assembly: `main`, and the batch model with its
    /// book in `stores` when the owner turned batches on. It builds the
    /// council model of the assembly too.
    ///
    /// # Errors
    ///
    /// Returns an error when the live model is not an OpenRouter model.
    #[cfg(feature = "batch")]
    pub fn models(
        &mut self,
        main: Arc<dyn AgentModel>,
        stores: Option<&Arc<littleguy_stores::SqliteStores>>,
    ) -> anyhow::Result<Models> {
        if let (Some(plan), Some(stores)) = (&self.plan, stores) {
            let book: Arc<dyn littleguy_core::batch_wait::BatchBook> = Arc::clone(stores) as _;
            self.council = Some(plan.council_model(Arc::clone(&book), Arc::clone(&self.pace))?);
            // The batches name the tick model, so no second tick model
            // is needed.
            return Ok(Models {
                main,
                batch: Some(plan.model(book, Arc::clone(&self.pace))?),
                #[cfg(feature = "tick-model")]
                tick: None,
                window: None,
            });
        }
        Ok(Models {
            main,
            batch: None,
            #[cfg(feature = "tick-model")]
            tick: self.tick.clone(),
            window: None,
        })
    }

    /// The models of one assembly: `main` and the tick model, since this
    /// build has no `batch` feature.
    ///
    /// # Errors
    ///
    /// Never returns an error. The batch build has the same signature.
    #[cfg(not(feature = "batch"))]
    #[expect(
        clippy::unnecessary_wraps,
        clippy::needless_pass_by_ref_mut,
        reason = "the batch build builds a model that can fail into self"
    )]
    #[cfg_attr(
        not(feature = "tick-model"),
        expect(clippy::unused_self, reason = "the tick-model build reads its model")
    )]
    pub fn models(
        &mut self,
        main: Arc<dyn AgentModel>,
        _stores: Option<&Arc<littleguy_stores::SqliteStores>>,
    ) -> anyhow::Result<Models> {
        Ok(Models {
            main,
            batch: None,
            #[cfg(feature = "tick-model")]
            tick: self.tick.clone(),
            window: None,
        })
    }
}
