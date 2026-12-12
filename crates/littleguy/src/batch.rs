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

/// The models of one harness: the live model, and the batch model when
/// the owner turned it on.
#[derive(Debug, Clone)]
pub struct Models {
    /// The model of every call that a person waits for.
    pub main: Arc<dyn AgentModel>,
    /// The model of the unattended calls, under [`BATCH_MODEL`].
    pub batch: Option<Arc<dyn AgentModel>>,
    /// The window of the live model, when it is known (ADR
    /// `the-window-of-the-model-bounds-the-op`). It sets the request cap
    /// when the config sets none.
    pub window: Option<crate::window::Window>,
}

impl Models {
    /// The harness model name of the unattended calls, or `None` for the
    /// live model.
    #[must_use]
    pub fn unattended(&self) -> Option<&'static str> {
        self.batch.as_ref().map(|_| BATCH_MODEL)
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
        Self {}
    }

    /// The harness model name of the unattended calls, or `None` for the
    /// live model.
    #[cfg(feature = "batch")]
    #[must_use]
    pub fn unattended(&self) -> Option<&'static str> {
        self.plan.as_ref().map(|_| BATCH_MODEL)
    }

    /// No batch model: this build has no `batch` feature.
    #[cfg(not(feature = "batch"))]
    #[expect(clippy::unused_self, reason = "the batch build reads its plan")]
    #[must_use]
    pub const fn unattended(&self) -> Option<&'static str> {
        None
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
            return Ok(Models {
                main,
                batch: Some(plan.model(book, Arc::clone(&self.pace))?),
                window: None,
            });
        }
        Ok(Models {
            main,
            batch: None,
            window: None,
        })
    }

    /// The models of one assembly: `main` alone, since this build has no
    /// `batch` feature.
    ///
    /// # Errors
    ///
    /// Never returns an error. The batch build has the same signature.
    #[cfg(not(feature = "batch"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        clippy::needless_pass_by_ref_mut,
        reason = "the batch build builds a model that can fail into self"
    )]
    pub fn models(
        &mut self,
        main: Arc<dyn AgentModel>,
        _stores: Option<&Arc<littleguy_stores::SqliteStores>>,
    ) -> anyhow::Result<Models> {
        Ok(Models {
            main,
            batch: None,
            window: None,
        })
    }
}
