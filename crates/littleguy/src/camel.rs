//! Camel routes that feed the assistant.
//!
//! Each `[[camel.route]]` of the config is a camel route, such as a watched
//! directory or a timer. Every route ends in one `harvest:` stream. The
//! bridge of harvest-camel takes each message off that stream in three
//! phases, so the runtime stays in the one task that owns it:
//!
//! 1. `receive` waits for messages and maps each one, in the camel task.
//! 2. `apply` writes them into the runtime, in the runtime task.
//! 3. `settle` acks, abandons or dead-letters each one, in the camel task.
//!
//! A message is acked only after its write is durable, so a crash before
//! that point leaves it for the next poll. The idempotency key of the
//! signal comes from a stable message id, so a redelivery runs once.
//!
//! A route with `reply` does not use the stream (ADR 0054). Its last step
//! sends the message to the job loop of the daemon as an [`Ask`], and waits
//! for the answer. The answer becomes the exchange body. The message id is
//! the idempotency key of the op, and the daemon keeps the reply by that
//! id, so a redelivery gets the same reply.
//!
//! A route has steps too (ADR 0055). Each URI of `to` runs after `from` and
//! before the end of the route. A `san-mateo:` step calls a provider through
//! San Mateo. A route with `tool` is a route that the assistant calls: the
//! tools in [`tools`] send to its `direct:` endpoint.

#[cfg(feature = "camel-san-mateo")]
pub mod san_mateo;
pub mod tools;

pub use tools::{Calls, route_tools};

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use autumn_harvest::entity::ENTITY_OP_SIGNAL;
use autumn_harvest_agent::{AGENT_WORKFLOW_NAME, Agent, AgentId, AgentOp};
use autumn_harvest_plugin::connector::{
    ConnectorError, DispatchOutcome, EventSource, MappedMessage, MappingError, MessageCoordinates,
    MessageCtx, PassSummary, SourceBinding,
};
use autumn_harvest_sqlite::SqliteAuthStore;
use camel_api::{Body, CamelError, Exchange, RuntimeCommand, Value};
use camel_builder::{RouteBuilder, StepAccumulator};
use camel_component_direct::DirectComponent;
use camel_component_file::FileComponent;
use camel_component_timer::TimerComponent;
use camel_core::CamelContext;
use harvest_camel::sqlite::{AppliedBatch, InboundBatch, SqliteDeadLetters, SqliteInbound};
use harvest_camel::{CamelSource, HarvestBridge, check_route};
use littleguy_core::{
    CamelReply, CamelRoute, ChannelId, Inbound, MessageId, Route, Routing, SenderId, byte_cut,
    ids::MAX_ID_BYTES, route,
};
use tokio::sync::{mpsc, oneshot, watch};

use crate::fnv::fnv1a;

/// The channel id of camel routes.
pub const CAMEL_CHANNEL: &str = "camel";

/// The one harvest stream that every route ends in.
pub const STREAM: &str = "littleguy";

/// The name of the connector binding. It is the dedupe namespace, so it
/// never changes.
const BINDING: &str = "littleguy-camel";

/// The header that holds the redelivery-stable id of a message.
pub const ID_HEADER: &str = "LittleguyMessageId";

/// The header that names the route of a message.
pub const ROUTE_HEADER: &str = "LittleguyRoute";

/// How long one receive waits for a message.
const RECEIVE_WAIT: Duration = Duration::from_millis(500);

/// The largest body that a reply route takes: 2 MiB, the input cap of
/// harvest.
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// The text of one message: the prompt of its route, then the body.
fn text_of(config: &CamelRoute, body: &str) -> String {
    config
        .prompt
        .as_deref()
        .map_or_else(|| body.to_owned(), |prompt| format!("{prompt}\n\n{body}"))
}

/// The id of the camel route of the config route `id`.
#[must_use]
pub fn camel_route_id(id: &str) -> String {
    format!("lg-{id}")
}

/// A stable id for one exchange, from the headers that the component sets.
///
/// A file keeps its path and modification time across polls, so a file
/// that is read again keeps its id. A timer fire has its name and time.
/// Any other exchange gets a fresh id, so it is never deduped.
#[must_use]
pub fn message_id_of(exchange: &Exchange) -> Value {
    let header = |name: &str| exchange.input.header(name).map(plain);
    if let Some(id) = header(ID_HEADER) {
        return Value::String(id);
    }
    let id = match (
        header("CamelFileAbsolutePath"),
        header("CamelFileLastModified"),
        header("CamelTimerName"),
        header("CamelTimerFiredTime"),
    ) {
        (Some(path), Some(modified), _, _) => format!("file:{path}@{modified}"),
        (_, _, Some(name), Some(fired)) => format!("timer:{name}@{fired}"),
        _ => {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            format!("exchange:{nanos}")
        }
    };
    Value::String(id)
}

/// The text of a header value: a string as it is, anything else as JSON.
fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), ToOwned::to_owned)
}

/// The agent message id of a camel message. A long id keeps its start and
/// ends in a hash of the whole, so it stays unique and fits the bound.
fn agent_message_id(route_id: &str, message_id: &str) -> Result<MessageId, MappingError> {
    let full = format!("camel:{route_id}:{message_id}");
    let text = if full.len() <= MAX_ID_BYTES {
        full
    } else {
        let hash = format!(":{:016x}", fnv1a(&full));
        let end = byte_cut::fit(&full, MAX_ID_BYTES - hash.len());
        format!("{}{hash}", &full[..end])
    };
    MessageId::new(text).map_err(|error| MappingError::Deserialize(error.to_string()))
}

/// What the mapper needs: the assistant, the routing table and the routes.
/// It also carries what the routes share with the daemon: the producers
/// of the tool routes, and the `san-mateo:` steps.
#[derive(Debug, Clone)]
pub struct Mapper {
    /// The assistant that each message goes to.
    pub assistant: AgentId,
    /// The routing table. It allows each route of the config.
    pub routing: Routing,
    /// The routes of the config.
    pub routes: Vec<CamelRoute>,
    /// What the routes share with the daemon.
    pub links: Links,
    /// The time zone of the clock line at the head of each message. With
    /// `None`, a message has no clock line (ADR 0065).
    #[cfg(feature = "clock")]
    pub zone: Option<jiff::tz::TimeZone>,
}

/// What the camel routes share with the daemon: the producers of the tool
/// routes, and the `san-mateo:` steps (ADR 0055).
#[derive(Debug, Clone, Default)]
pub struct Links {
    /// The producers of the tool routes, which the route tools read.
    pub calls: Calls,
    /// The `san-mateo:` steps on the San Mateo of the daemon. `None` when
    /// the config has no `[san_mateo]` section.
    #[cfg(feature = "camel-san-mateo")]
    pub san_mateo: Option<san_mateo::SanMateoSteps>,
}

impl Mapper {
    /// Maps one camel message to an op for the assistant. Returns the op
    /// and the sender of the message.
    ///
    /// # Errors
    ///
    /// Returns `Deserialize` for a body that is not UTF-8 or a message with
    /// no stable id, and `Rejected` for a route that the routing table
    /// drops. Each one is poison, so it goes to the dead letters.
    pub fn map(&self, ctx: &MessageCtx) -> Result<(MappedMessage, SenderId), MappingError> {
        let route_id = ctx
            .header(ROUTE_HEADER)
            .ok_or_else(|| MappingError::Rejected(format!("the message has no {ROUTE_HEADER}")))?;
        let config = self
            .routes
            .iter()
            .find(|r| r.id == route_id)
            .ok_or_else(|| MappingError::Rejected(format!("no camel route is `{route_id}`")))?;
        let MessageCoordinates::Opaque { id, .. } = &ctx.coordinates else {
            return Err(MappingError::Deserialize(String::from(
                "the message has no stable id",
            )));
        };
        let body = std::str::from_utf8(&ctx.raw_body)
            .map_err(|_| MappingError::Deserialize(String::from("the body is not UTF-8 text")))?;
        let text = text_of(config, body);
        let message_id = agent_message_id(route_id, id)?;
        let inbound = Inbound {
            channel: ChannelId::new(CAMEL_CHANNEL)
                .map_err(|error| MappingError::Rejected(error.to_string()))?,
            sender: config
                .sender()
                .map_err(|error| MappingError::Rejected(error.to_string()))?,
            message_id: message_id.clone(),
            text,
        };
        match route(&self.routing, &inbound) {
            Route::Agent(agent) if agent == self.assistant => {}
            _ => {
                return Err(MappingError::Rejected(format!(
                    "the routing table drops {}",
                    inbound.sender
                )));
            }
        }
        let sender = inbound.sender.clone();
        // The model reads the time at the head of the message (ADR 0065).
        #[cfg(feature = "clock")]
        let text = self.zone.as_ref().map_or_else(
            || inbound.text.clone(),
            |zone| crate::clock::stamped(&inbound.text, jiff::Timestamp::now(), zone),
        );
        #[cfg(not(feature = "clock"))]
        let text = inbound.text;
        let op = AgentOp::message_with_id(text.as_str(), message_id.as_str());
        let mapped = MappedMessage::new(self.assistant.as_str(), Agent::payload(&op));
        Ok((mapped, sender))
    }
}

/// The senders of the messages that the mapper mapped since the last take.
/// A batch hides its messages, so the mapper keeps the senders beside it.
type Heard = Arc<Mutex<Vec<SenderId>>>;

/// The senders of the messages that `applied` wrote as new ops. `senders`
/// has the sender of each mapped message, in the order of the batch. A
/// message that came again writes nothing, so no run answers it.
#[must_use]
pub fn taken(applied: &AppliedBatch, senders: Vec<SenderId>) -> Vec<SenderId> {
    applied
        .outcomes()
        .filter(|outcome| {
            !matches!(
                outcome,
                DispatchOutcome::Malformed(_) | DispatchOutcome::MappingRejected(_)
            )
        })
        .zip(senders)
        .filter(|(outcome, _)| matches!(outcome, DispatchOutcome::Dispatched { .. }))
        .map(|(_, sender)| sender)
        .collect()
}

/// The receiving end of the bridge. One loop reads it.
#[derive(Debug, Clone)]
pub struct Inbox {
    inbound: Arc<SqliteInbound>,
    heard: Heard,
}

impl Inbox {
    /// Waits up to `timeout` for a batch. Returns it with its senders.
    ///
    /// # Errors
    ///
    /// Returns the error of the source, such as a closed bridge.
    pub async fn receive(
        &self,
        timeout: Duration,
    ) -> Result<(InboundBatch, Vec<SenderId>), ConnectorError> {
        let batch = self.inbound.receive(timeout).await?;
        let mut heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        Ok((batch, std::mem::take(&mut *heard)))
    }

    /// Settles each message of `applied`, so its route goes on.
    pub async fn settle(&self, applied: AppliedBatch) -> PassSummary {
        self.inbound.settle(applied).await
    }
}

/// The connector binding of every route. A reload replaces the mapper
/// behind `mapper`. `heard` gets the sender of each mapped message.
#[must_use]
fn binding(mapper: Arc<RwLock<Mapper>>, heard: Heard) -> SourceBinding {
    SourceBinding::signals_with_start(BINDING, STREAM, AGENT_WORKFLOW_NAME, ENTITY_OP_SIGNAL)
        .map_raw(move |ctx| {
            let (message, sender) = mapper
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .map(ctx)?;
            heard
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(sender);
            Ok(message)
        })
}

/// One message of a reply route, for the job loop of the daemon.
#[derive(Debug)]
pub struct Ask {
    /// The message, on the camel channel.
    pub inbound: Inbound,
    /// Whether the run may write or act outside. With `false`, it may only
    /// read.
    pub actions: bool,
    /// Where the answer goes: the reply text, or why there is none.
    pub reply: oneshot::Sender<Result<String, String>>,
}

/// The future of one send of an [`Asker`].
type Sending = Pin<Box<dyn Future<Output = bool> + Send>>;

/// How a reply route reaches the job loop. A send returns `false` when the
/// loop is gone.
#[derive(Clone)]
pub struct Asker(Arc<dyn Fn(Ask) -> Sending + Send + Sync>);

impl std::fmt::Debug for Asker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Asker(..)")
    }
}

impl Asker {
    /// An asker that sends each ask with `send`.
    pub fn new(send: impl Fn(Ask) -> Sending + Send + Sync + 'static) -> Self {
        Self(Arc::new(send))
    }

    /// An asker with no job loop. Each send fails. A check of the routes
    /// uses it, because it runs no route.
    #[must_use]
    pub fn none() -> Self {
        Self::new(|_| Box::pin(std::future::ready(false)))
    }

    /// Sends `ask`. Returns `false` when the job loop is gone.
    async fn send(&self, ask: Ask) -> bool {
        (self.0)(ask).await
    }
}

/// The message that the exchange of the reply route `config` carries.
/// The error says why the exchange fails.
async fn inbound_of(config: &CamelRoute, exchange: &mut Exchange) -> Result<Inbound, String> {
    let id = exchange
        .input
        .header(ID_HEADER)
        .map(plain)
        .ok_or_else(|| format!("the message has no {ID_HEADER}"))?;
    let body = std::mem::take(&mut exchange.input.body)
        .into_bytes(MAX_BODY_BYTES)
        .await
        .map_err(|error| error.to_string())?;
    let body = std::str::from_utf8(&body).map_err(|_| "the body is not UTF-8 text")?;
    Ok(Inbound {
        channel: ChannelId::new(CAMEL_CHANNEL).map_err(|error| error.to_string())?,
        sender: config.sender().map_err(|error| error.to_string())?,
        message_id: agent_message_id(&config.id, &id).map_err(|error| error.to_string())?,
        text: text_of(config, body),
    })
}

/// Sends the exchange of the reply route `config` to the job loop, and
/// waits for the answer. The answer becomes the body. The wait ends after
/// `reply.timeout_secs`, or when the route stops. The error says why the
/// exchange fails.
async fn ask(
    config: &CamelRoute,
    reply: CamelReply,
    asker: &Asker,
    mut stop: watch::Receiver<bool>,
    exchange: &mut Exchange,
) -> Result<(), String> {
    let wait = Duration::from_secs(reply.timeout_secs);
    let answer = async {
        let inbound = inbound_of(config, exchange).await?;
        let (tx, rx) = oneshot::channel();
        let request = Ask {
            inbound,
            actions: reply.actions,
            reply: tx,
        };
        if !asker.send(request).await {
            return Err(String::from(STOPPING));
        }
        rx.await.unwrap_or_else(|_| Err(String::from(STOPPING)))
    };
    let answer = tokio::select! {
        answer = tokio::time::timeout(wait, answer) => answer
            .map_err(|_| format!("no answer within {} s", reply.timeout_secs))??,
        _ = stop.wait_for(|stop| *stop) => {
            return Err(String::from("the route stops: send the message again"));
        }
    };
    exchange.input.body = Body::Text(answer);
    Ok(())
}

/// Why a reply route fails while the daemon stops.
const STOPPING: &str = "the daemon is stopping";

/// Whether the route `config` keys each message by its body. A timer route
/// with steps polls, so the same answer twice is one message.
fn keyed_by_body(config: &CamelRoute) -> bool {
    config.reply.is_none()
        && config.tool.is_none()
        && !config.to.is_empty()
        && config.from.starts_with("timer:")
}

/// Keys the exchange by its body, and keeps the body as text or bytes.
#[expect(
    clippy::result_large_err,
    reason = "a camel processor returns CamelError by value"
)]
async fn key_by_body(exchange: &mut Exchange) -> Result<(), CamelError> {
    let bytes = std::mem::take(&mut exchange.input.body)
        .into_bytes(MAX_BODY_BYTES)
        .await?;
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => {
            let id = format!("body:{:016x}", fnv1a(&text));
            exchange.input.set_header(ID_HEADER, Value::String(id));
            exchange.input.body = Body::Text(text);
        }
        Err(_) => exchange.input.body = Body::Bytes(bytes),
    }
    Ok(())
}

/// The camel route of the config route `config`. A reply route sends each
/// exchange to `asker`, and stops to wait when `stop` turns true.
fn definition(
    config: &CamelRoute,
    asker: &Asker,
    stop: &watch::Receiver<bool>,
) -> Result<camel_core::route::RouteDefinition> {
    let mut builder = RouteBuilder::from(&config.from)
        .route_id(camel_route_id(&config.id))
        .set_header(ROUTE_HEADER, Value::String(config.id.clone()))
        .set_header_fn(ID_HEADER, message_id_of);
    for step in &config.to {
        builder = builder.to(step);
    }
    let builder = match config.reply {
        // A tool route answers its caller with the body of its last step.
        None if config.tool.is_some() => builder,
        Some(reply) => {
            let (config, asker, stop) = (Arc::new(config.clone()), asker.clone(), stop.clone());
            builder.process(move |exchange| {
                let (config, asker, stop) = (Arc::clone(&config), asker.clone(), stop.clone());
                async move {
                    let mut exchange = exchange;
                    match ask(&config, reply, &asker, stop, &mut exchange).await {
                        Ok(()) => Ok(exchange),
                        Err(why) => Err(CamelError::ProcessorError(why)),
                    }
                }
            })
        }
        None if keyed_by_body(config) => builder
            .process(|exchange| async move {
                let mut exchange = exchange;
                key_by_body(&mut exchange).await?;
                Ok(exchange)
            })
            .to(format!("harvest:{STREAM}?idHeader={ID_HEADER}")),
        None => builder.to(format!("harvest:{STREAM}?idHeader={ID_HEADER}")),
    };
    let definition = builder
        .build()
        .with_context(|| format!("building camel route `{}`", config.id))?;
    check_route(&definition).with_context(|| format!("camel route `{}`", config.id))?;
    Ok(definition)
}

/// Checks that each route of `routes` builds, before a reload changes
/// anything.
///
/// # Errors
///
/// Returns the error of the first route that does not build.
pub fn check_routes(routes: &[CamelRoute]) -> Result<()> {
    let (asker, (_, stop)) = (Asker::none(), watch::channel(false));
    routes
        .iter()
        .try_for_each(|config| definition(config, &asker, &stop).map(drop))
}

/// The senders of the camel channel.
///
/// # Errors
///
/// Never for a checked config.
pub fn senders(routes: &[CamelRoute]) -> Result<Vec<SenderId>> {
    routes
        .iter()
        .map(|r| r.sender().context("a camel route id"))
        .collect()
}

/// One batch for the runtime task to apply.
#[derive(Debug)]
pub struct Apply {
    /// The mapped messages.
    pub batch: InboundBatch,
    /// The sender of each mapped message (ADR `a-provider-call-says-why`).
    pub senders: Vec<SenderId>,
    /// Where the applied batch goes back.
    pub reply: oneshot::Sender<AppliedBatch>,
}

/// The running camel context and its bridge.
pub struct Camel {
    context: CamelContext,
    source: Arc<CamelSource>,
    inbound: Inbox,
    mapper: Arc<RwLock<Mapper>>,
    routes: Vec<CamelRoute>,
    asker: Asker,
    /// The stop signal of each route, by route id.
    stops: Stops,
    /// The producers of the tool routes.
    calls: Calls,
}

/// The stop signals of the routes, by route id. A reply route that waits
/// fails at once when its route stops, so a stop does not wait for it.
#[derive(Debug, Default)]
struct Stops(std::collections::HashMap<String, watch::Sender<bool>>);

impl Stops {
    /// A new stop signal for the route `id`.
    fn start(&mut self, id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        self.0.insert(id.to_owned(), tx);
        rx
    }

    /// Stops the waits of the route `id`.
    fn stop(&mut self, id: &str) {
        if let Some(tx) = self.0.remove(id) {
            tx.send_replace(true);
        }
    }

    /// Stops the waits of each route.
    fn stop_all(&mut self) {
        for (_, tx) in self.0.drain() {
            tx.send_replace(true);
        }
    }
}

impl std::fmt::Debug for Camel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Camel")
            .field("inbound", &self.inbound)
            .finish_non_exhaustive()
    }
}

impl Camel {
    /// Starts every route of `mapper`. Dead letters go to the database at
    /// `db`, in `harvest_connector_dead_letters`. A reply route sends each
    /// message to `asker`.
    ///
    /// # Errors
    ///
    /// Returns an error when a route does not build or start, or the dead
    /// letter store does not open.
    pub async fn start(mapper: Mapper, db: &Path, asker: Asker) -> Result<Self> {
        let routes = mapper.routes.clone();
        let mapper = Arc::new(RwLock::new(mapper));
        let (source, component) = HarvestBridge::new(STREAM);
        let store = SqliteAuthStore::open(db)
            .with_context(|| format!("opening the dead letters in {}", db.display()))?;
        let heard = Heard::default();
        let inbound = SqliteInbound::new(
            binding(Arc::clone(&mapper), Arc::clone(&heard)),
            Arc::clone(&source) as Arc<dyn EventSource>,
        )
        .context("the camel binding")?
        .with_dead_letter_sink(Arc::new(SqliteDeadLetters::new(Arc::new(store))));
        let mut context = CamelContext::builder()
            .build()
            .await
            .context("building the camel context")?;
        context.register_component(FileComponent::new());
        context.register_component(TimerComponent::new());
        context.register_component(DirectComponent::new());
        context.register_component(component);
        let links = {
            let mapper = mapper.read().unwrap_or_else(PoisonError::into_inner);
            needs_steps(&mapper)?;
            mapper.links.clone()
        };
        #[cfg(feature = "camel-san-mateo")]
        if let Some(steps) = &links.san_mateo {
            context.register_component(steps.component());
        }
        let calls = links.calls;
        let mut stops = Stops::default();
        for config in &routes {
            context
                .add_route_definition(definition(config, &asker, &stops.start(&config.id))?)
                .await
                .with_context(|| format!("adding camel route `{}`", config.id))?;
        }
        context.start().await.context("starting the camel routes")?;
        let camel = Self {
            context,
            source,
            inbound: Inbox {
                inbound: Arc::new(inbound),
                heard,
            },
            mapper,
            routes,
            asker,
            stops,
            calls,
        };
        for config in &camel.routes {
            camel.serve_tool(config)?;
        }
        tracing::info!(routes = camel.routes.len(), "camel routes are running");
        Ok(camel)
    }

    /// Runs the routes of `mapper` in place of the routes that run. A route
    /// that is gone or changed stops first. Then the new mapper takes the
    /// messages, and each new or changed route starts. A route that did not
    /// change runs on.
    ///
    /// # Errors
    ///
    /// Returns an error when a route does not stop, build or start.
    pub async fn reload(&mut self, mapper: Mapper) -> Result<()> {
        needs_steps(&mapper)?;
        let next = mapper.routes.clone();
        let runtime = self.context.runtime();
        let gone: Vec<CamelRoute> = self
            .routes
            .iter()
            .filter(|route| !next.contains(route))
            .cloned()
            .collect();
        for config in &gone {
            // A reply that waits fails now, so the stop does not wait.
            self.stops.stop(&config.id);
            self.calls.remove(&config.id);
            let route_id = camel_route_id(&config.id);
            for command in [
                RuntimeCommand::StopRoute {
                    route_id: route_id.clone(),
                    command_id: command_id(),
                    causation_id: None,
                    // A reload removes the route. `None` keeps the default
                    // shutdown bound of the route registry, as camel 0.57 did.
                    stop_budget: None,
                },
                RuntimeCommand::RemoveRoute {
                    route_id: route_id.clone(),
                    command_id: command_id(),
                    causation_id: None,
                },
            ] {
                runtime
                    .execute(command)
                    .await
                    .with_context(|| format!("stopping camel route `{}`", config.id))?;
            }
            self.routes.retain(|route| route != config);
        }
        *self.mapper.write().unwrap_or_else(PoisonError::into_inner) = mapper;
        let added: Vec<CamelRoute> = next
            .iter()
            .filter(|route| !self.routes.contains(route))
            .cloned()
            .collect();
        for config in &added {
            let stop = self.stops.start(&config.id);
            self.context
                .add_route_definition(definition(config, &self.asker, &stop)?)
                .await
                .with_context(|| format!("adding camel route `{}`", config.id))?;
            runtime
                .execute(RuntimeCommand::StartRoute {
                    route_id: camel_route_id(&config.id),
                    command_id: command_id(),
                    causation_id: None,
                })
                .await
                .with_context(|| format!("starting camel route `{}`", config.id))?;
            // A later failure leaves this route in the list, so the next
            // reload does not add it twice.
            self.routes.push(config.clone());
            self.serve_tool(config)?;
        }
        self.routes = next;
        tracing::info!(routes = self.routes.len(), "camel routes reloaded");
        Ok(())
    }

    /// Puts the producer of the tool route `config` into the calls, so the
    /// route tools reach it. Another route needs none.
    fn serve_tool(&self, config: &CamelRoute) -> Result<()> {
        if config.tool.is_some() {
            let producer = self
                .producer(&config.from)
                .with_context(|| format!("calling camel route `{}`", config.id))?;
            self.calls.insert(&config.id, producer);
        }
        Ok(())
    }

    /// A producer for the `direct:` endpoint `uri`. It stays usable while
    /// the context runs.
    pub fn producer(&self, uri: &str) -> Result<camel_api::BoxProcessor> {
        use camel_component_api::{NoOpComponentContext, RuntimeObservability};
        let direct = self.context.registry().get_or_err("direct")?;
        let endpoint = direct.create_endpoint(uri, &self.context)?;
        let observe: Arc<dyn RuntimeObservability> = Arc::new(NoOpComponentContext);
        Ok(endpoint.create_producer(observe, &self.context.producer_context())?)
    }

    /// The bridge, for the loop that receives and settles.
    #[must_use]
    pub fn inbound(&self) -> Inbox {
        self.inbound.clone()
    }

    /// Stops the routes and closes the bridge. A message in flight is not
    /// acked, so the next start reads it again.
    pub async fn stop(mut self) {
        self.stops.stop_all();
        self.calls.clear();
        if let Err(error) = self.context.stop().await {
            tracing::warn!(%error, "the camel routes did not stop cleanly");
        }
        self.source.close().await;
    }
}

/// Whether a route of `mapper` has a `san-mateo:` step.
fn calls_san_mateo(mapper: &Mapper) -> bool {
    mapper
        .routes
        .iter()
        .flat_map(|route| &route.to)
        .any(|step| littleguy_core::san_mateo_integration(step).is_some())
}

/// Checks that the steps of `mapper` have their component.
///
/// # Errors
///
/// Returns an error when a route has a `san-mateo:` step, and the daemon
/// runs no San Mateo.
fn needs_steps(mapper: &Mapper) -> Result<()> {
    #[cfg(feature = "camel-san-mateo")]
    let runs = mapper.links.san_mateo.is_some();
    #[cfg(not(feature = "camel-san-mateo"))]
    let runs = false;
    if calls_san_mateo(mapper) && !runs {
        anyhow::bail!(
            "a camel route has a `san-mateo:` step, but San Mateo does not run: add a \
             [san_mateo] section, and build lg with the `camel-san-mateo` feature"
        );
    }
    Ok(())
}

/// A fresh id for one command of the camel runtime.
fn command_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("lg-reload-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Receives batches, has the runtime task apply them, and settles them.
/// `wrap` turns each batch into a job of `jobs`. It ends when the bridge
/// closes or the runtime task stops.
pub async fn pump<T>(inbox: Inbox, jobs: mpsc::Sender<T>, wrap: fn(Apply) -> T) {
    loop {
        let (batch, senders) = match inbox.receive(RECEIVE_WAIT).await {
            Ok(received) => received,
            Err(ConnectorError::Closed) => return,
            Err(error) => {
                tracing::warn!(%error, "a camel receive failed");
                tokio::time::sleep(RECEIVE_WAIT).await;
                continue;
            }
        };
        if batch.is_empty() {
            continue;
        }
        let (reply, applied) = oneshot::channel();
        let apply = Apply {
            batch,
            senders,
            reply,
        };
        if jobs.send(wrap(apply)).await.is_err() {
            return;
        }
        let Ok(applied) = applied.await else {
            return;
        };
        let summary = inbox.settle(applied).await;
        tracing::info!(
            received = summary.received,
            acked = summary.acked,
            retried = summary.retried,
            dead_lettered = summary.dead_lettered,
            "settled camel messages"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use autumn_harvest_plugin::connector::{InboundMessage, MessageHandle};
    use camel_api::Message;
    use littleguy_core::{ChannelRule, OwnerName};

    use super::*;

    fn route(id: &str, prompt: Option<&str>) -> CamelRoute {
        CamelRoute {
            id: id.to_owned(),
            from: String::from("file:/in"),
            to: Vec::new(),
            prompt: prompt.map(ToOwned::to_owned),
            reply: None,
            tool: None,
        }
    }

    const REPLY: CamelReply = CamelReply {
        timeout_secs: 5,
        actions: false,
    };

    fn asked(body: camel_api::Body, id: Option<&str>) -> Exchange {
        let mut message = Message::new(body);
        if let Some(id) = id {
            message.set_header(ID_HEADER, Value::from(id));
        }
        Exchange::new(message)
    }

    #[tokio::test]
    async fn a_reply_route_fails_with_a_reason_for_its_caller() {
        let config = route("ask", None);
        let (stop_tx, stop) = watch::channel(false);
        let text = || camel_api::Body::Text(String::from("hi"));
        let mut exchange = asked(text(), None);
        let none = ask(&config, REPLY, &Asker::none(), stop.clone(), &mut exchange).await;
        assert_eq!(none, Err(format!("the message has no {ID_HEADER}")));
        let mut exchange = asked(text(), Some("1"));
        let gone = ask(&config, REPLY, &Asker::none(), stop.clone(), &mut exchange).await;
        assert_eq!(gone, Err(String::from(STOPPING)), "no job loop");
        let big = camel_api::Body::Text("x".repeat(MAX_BODY_BYTES + 1));
        let mut exchange = asked(big, Some("2"));
        let large = ask(&config, REPLY, &Asker::none(), stop.clone(), &mut exchange).await;
        assert!(
            large.is_err() && large != Err(String::from(STOPPING)),
            "{large:?}"
        );
        // An asker that never answers waits until the route stops.
        let silent = Asker::new(|ask| {
            Box::pin(async move {
                std::mem::forget(ask);
                true
            })
        });
        let mut exchange = asked(text(), Some("3"));
        let waits = ask(&config, REPLY, &silent, stop, &mut exchange);
        stop_tx.send_replace(true);
        assert_eq!(
            waits.await,
            Err(String::from("the route stops: send the message again"))
        );
    }

    fn table(routes: Vec<CamelRoute>, allowed: &[&str]) -> Mapper {
        let owner = OwnerName::new("mark").unwrap();
        let rule = ChannelRule {
            enabled: true,
            pairing: false,
            allowed: allowed.iter().map(|s| SenderId::new(*s).unwrap()).collect(),
        };
        let routing = Routing::new(&owner)
            .unwrap()
            .channel(ChannelId::new(CAMEL_CHANNEL).unwrap(), rule);
        Mapper {
            assistant: routing.assistant().clone(),
            routing,
            routes,
            links: Links::default(),
            #[cfg(feature = "clock")]
            zone: None,
        }
    }

    fn ctx(headers: &[(&str, &str)], id: Option<&str>, body: &[u8]) -> MessageCtx {
        let coordinates = id.map_or_else(
            || MessageCoordinates::KafkaOffset {
                topic: String::from(STREAM),
                partition: 0,
                offset: 1,
            },
            |id| MessageCoordinates::Opaque {
                stream: String::from(STREAM),
                id: id.to_owned(),
            },
        );
        let message = InboundMessage {
            coordinates,
            payload: body.to_vec(),
            key: None,
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            handle: MessageHandle::opaque(String::from("h")),
        };
        MessageCtx::new(BINDING, &message)
    }

    #[test]
    fn a_message_becomes_an_op_for_the_assistant() {
        let one = table(vec![route("inbox", Some("Read it."))], &["camel:inbox"]);
        let (mapped, _) = one
            .map(&ctx(
                &[(ROUTE_HEADER, "inbox")],
                Some("file:/in/a@1"),
                b"hello",
            ))
            .unwrap();
        assert_eq!(mapped.workflow_id.as_str(), "assistant/mark");
        let op = AgentOp::message_with_id("Read it.\n\nhello", "camel:inbox:file:/in/a@1");
        assert_eq!(mapped.payload, Agent::payload(&op));
        let bare = table(vec![route("inbox", None)], &["camel:inbox"]);
        let (mapped, _) = bare
            .map(&ctx(&[(ROUTE_HEADER, "inbox")], Some("x"), b"hello"))
            .unwrap();
        assert_eq!(
            mapped.payload,
            Agent::payload(&AgentOp::message_with_id("hello", "camel:inbox:x"))
        );
    }

    #[cfg(feature = "clock")]
    #[test]
    fn a_message_starts_with_the_clock_line_of_the_owner() {
        let mut one = table(vec![route("inbox", Some("Read it."))], &["camel:inbox"]);
        one.zone = Some(crate::clock::zone("America/New_York"));
        let (mapped, _) = one
            .map(&ctx(&[(ROUTE_HEADER, "inbox")], Some("x"), b"hello"))
            .unwrap();
        let payload = mapped.payload.to_string();
        assert!(payload.contains("[littleguy clock] "), "{payload}");
        assert!(
            payload.contains("(America/New_York)\\nRead it."),
            "{payload}"
        );
    }

    #[test]
    fn bad_messages_are_poison() {
        let one = table(vec![route("inbox", None)], &["camel:inbox"]);
        let header = [(ROUTE_HEADER, "inbox")];
        assert!(matches!(
            one.map(&ctx(&[], Some("x"), b"hi")),
            Err(MappingError::Rejected(_))
        ));
        assert!(matches!(
            one.map(&ctx(&[(ROUTE_HEADER, "other")], Some("x"), b"hi")),
            Err(MappingError::Rejected(_))
        ));
        assert!(matches!(
            one.map(&ctx(&header, None, b"hi")),
            Err(MappingError::Deserialize(_))
        ));
        assert!(matches!(
            one.map(&ctx(&header, Some("x"), &[0xff, 0xfe])),
            Err(MappingError::Deserialize(_))
        ));
        let closed = table(vec![route("inbox", None)], &[]);
        assert!(matches!(
            closed.map(&ctx(&header, Some("x"), b"hi")),
            Err(MappingError::Rejected(m)) if m.contains("camel:inbox")
        ));
    }

    #[test]
    fn a_long_id_is_hashed_to_fit() {
        let long = "p/".repeat(200);
        let a = agent_message_id("inbox", &long).unwrap();
        let b = agent_message_id("inbox", &format!("{long}x")).unwrap();
        assert!(a.as_str().len() <= MAX_ID_BYTES);
        assert_ne!(a, b);
        assert_eq!(a, agent_message_id("inbox", &long).unwrap(), "stable");
    }

    #[test]
    fn a_long_id_that_is_not_ascii_is_an_error_not_a_panic() {
        // Each "é" is 2 bytes. With a pad of 0 or 1, one cut falls on a
        // character boundary and one falls inside an "é". An id holds only
        // graphic ASCII, so both are errors.
        for pad in 0..2 {
            let long = format!("{}{}", "p".repeat(pad), "é".repeat(200));
            assert!(matches!(
                agent_message_id("inbox", &long),
                Err(MappingError::Deserialize(m)) if m.contains("not ASCII")
            ));
        }
    }

    #[test]
    fn the_message_id_comes_from_stable_headers() {
        let with = |headers: &[(&str, Value)]| {
            let mut message = Message::new("x");
            for (name, value) in headers {
                message.set_header(*name, value.clone());
            }
            message_id_of(&Exchange::new(message))
        };
        assert_eq!(
            with(&[(ID_HEADER, Value::from("given"))]),
            Value::from("given")
        );
        assert_eq!(
            with(&[
                ("CamelFileAbsolutePath", Value::from("/in/a.txt")),
                ("CamelFileLastModified", Value::from(17)),
            ]),
            Value::from("file:/in/a.txt@17")
        );
        assert_eq!(
            with(&[
                ("CamelTimerName", Value::from("t")),
                ("CamelTimerFiredTime", Value::from("2026")),
            ]),
            Value::from("timer:t@2026")
        );
        let fresh = with(&[]);
        assert!(fresh.as_str().is_some_and(|id| id.starts_with("exchange:")));
    }
}
