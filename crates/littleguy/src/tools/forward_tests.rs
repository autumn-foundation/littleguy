//! Each wrapper of a tool keeps what the inner tool declares (issue #473).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest::jiff::Timestamp;
use autumn_harvest_agent::reversibility::conformance::{CaseCall, CaseRig, FenceCase, FenceTarget};
use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Fence, Inverse, KeyPlacement, Reconciled, RemoteCopy,
    Reversibility, TargetRef, UndoToken, declared_class, lint_tool, startup_lint,
};
use autumn_harvest_agent::{AgentError, BoxFuture, RunId, Tool, ToolContext, ToolEffect};
use littleguy_core::ToolsConfig;
use serde_json::{Value, json};

use super::Tools;

/// A target that never changes, for the fence case of [`Declares`].
struct Still;

impl FenceTarget for Still {
    fn observe<'a>(&'a self, _call: &'a CaseCall) -> BoxFuture<'a, Result<String, AgentError>> {
        Box::pin(async { Ok(String::new()) })
    }

    fn interfere<'a>(&'a self, _call: &'a CaseCall) -> BoxFuture<'a, Result<String, AgentError>> {
        Box::pin(async { Ok(String::new()) })
    }

    fn arm_race<'a>(&'a self, _call: &'a CaseCall) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }

    fn raced<'a>(
        &'a self,
        _call: &'a CaseCall,
    ) -> BoxFuture<'a, Result<Option<String>, AgentError>> {
        Box::pin(async { Ok(None) })
    }
}

fn rig() -> CaseRig {
    CaseRig::new(Arc::new(Declares::default()), Arc::new(Still), json!({}))
}

/// A tool that gives a value other than the default from each method, and
/// counts the calls that reach it.
#[derive(Debug, Default)]
struct Declares {
    labels: Vec<String>,
    executes: AtomicUsize,
    effects: AtomicUsize,
    reconciles: AtomicUsize,
    compensations: AtomicUsize,
}

impl Declares {
    fn shared() -> Arc<Self> {
        Arc::new(Self {
            labels: vec![String::from("a-label")],
            ..Self::default()
        })
    }
}

fn target() -> TargetRef {
    TargetRef::new("note:n1").unwrap_or_default()
}

impl Tool for Declares {
    fn name(&self) -> &'static str {
        "declares"
    }

    fn description(&self) -> &'static str {
        "A tool that declares each value."
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object", "title": "declares"})
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        self.executes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(json!("plain")) })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Internal
    }

    fn labels(&self) -> &[String] {
        &self.labels
    }

    fn interruptible(&self) -> bool {
        true
    }

    fn uses_workspace(&self) -> bool {
        true
    }

    fn reversibility(&self) -> Reversibility {
        Reversibility::Residue
    }

    fn idempotent(&self) -> bool {
        true
    }

    fn retriable(&self) -> bool {
        true
    }

    fn reconciles(&self) -> bool {
        false
    }

    fn reconcile<'a>(
        &'a self,
        _input: Value,
        _capture: Option<&'a Classified>,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        self.reconciles.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Reconciled::landed(json!("reconciled"))) })
    }

    fn key_placement(&self) -> Option<KeyPlacement> {
        Some(KeyPlacement::ClientAssignedName)
    }

    fn compensates(&self) -> bool {
        true
    }

    fn captures(&self) -> bool {
        true
    }

    fn classify<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Classified, AgentError>> {
        Box::pin(async { Ok(Classified::new(Reversibility::Clean, target())) })
    }

    fn execute_effect<'a>(
        &'a self,
        _input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        self.effects.fetch_add(1, Ordering::SeqCst);
        let token = UndoToken::new(ctx.effect_key(), target(), Inverse::Discard);
        Box::pin(async move { Ok(Executed::new(json!("effect")).with_undo(token)) })
    }

    fn compensate<'a>(
        &'a self,
        _token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.compensations.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(CompensationStatus::Restored) })
    }

    fn discards_before_image(&self) -> bool {
        true
    }

    fn discard_before_image<'a>(
        &'a self,
        _copy: &'a RemoteCopy,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }

    fn fence(&self) -> Fence {
        Fence::VersionCas
    }

    fn fence_case(&self) -> Option<FenceCase> {
        Some(FenceCase::new(rig))
    }
}

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), "c-1")
}

/// One wrapper of a tool.
type Layer = Box<dyn Fn(Arc<dyn Tool>) -> Arc<dyn Tool>>;

/// The wrappers of this build, each alone, then all of them in the order
/// of `daemon::reload`: uncopied, then traced, then watched, then spanned.
fn wrappings(inner: &Arc<Declares>) -> Vec<(&'static str, Arc<dyn Tool>)> {
    let layers: Vec<(&'static str, Layer)> = vec![
        #[cfg(feature = "masking")]
        ("uncopied", Box::new(crate::uncopied::Uncopied::wrap)),
        #[cfg(feature = "self-debug")]
        ("traced", {
            let traces = Arc::new(crate::trace::Traces::default());
            Box::new(move |tool| crate::trace::Traced::wrap(tool, &traces))
        }),
        #[cfg(feature = "acp")]
        ("watched", {
            let live = Arc::new(crate::daemon::live::Live::default());
            Box::new(move |tool| crate::watched::Watched::wrap(tool, &live))
        }),
        ("spanned", Box::new(crate::telemetry::SpannedTool::wrap)),
        #[cfg(feature = "reflexes")]
        ("reflexed", {
            let config = littleguy_core::Config::parse(
                "owner = 'mark'\n[[reflex]]\nname = 'a'\n\
                 when = { move = 'calls', tool = 'declares' }\n\
                 then = { say = 'hi' }\nexpect = { move = 'runs' }",
            )
            .unwrap();
            let book = Arc::new(
                crate::reflexes::Book::new(
                    &config.reflex,
                    None,
                    &[],
                    std::collections::BTreeMap::new(),
                    crate::reflexes::measure::Measure::new(None),
                    &Arc::default(),
                )
                .unwrap(),
            );
            Box::new(move |tool| {
                let wrapped = book.wrap(Arc::clone(&tool));
                assert!(!Arc::ptr_eq(&wrapped, &tool), "the rule meets the tool");
                wrapped
            })
        }),
        #[cfg(feature = "research")]
        ("source files", {
            let files = crate::source_files::Files::new(
                std::path::PathBuf::from("/nowhere"),
                autumn_harvest::payload_codec::PayloadCodecs::default(),
                String::from("agent:a"),
                Arc::default(),
            );
            Box::new(move |tool| crate::source_files::SourceFiles::over(tool, &files))
        }),
    ];
    let tool = || Arc::clone(inner) as Arc<dyn Tool>;
    let mut all: Vec<_> = layers
        .iter()
        .map(|(name, wrap)| (*name, wrap(tool())))
        .collect();
    all.push((
        "all",
        layers.iter().fold(tool(), |tool, (_, wrap)| wrap(tool)),
    ));
    all
}

#[tokio::test]
async fn a_wrapper_gives_each_declared_value_of_its_inner_tool() {
    let inner = Declares::shared();
    let ctx = ctx();
    let copy = RemoteCopy::new("copy-1", Timestamp::UNIX_EPOCH);
    for (name, wrapped) in wrappings(&inner) {
        assert_eq!(wrapped.name(), inner.name(), "{name}");
        assert_eq!(wrapped.description(), inner.description(), "{name}");
        assert_eq!(wrapped.input_schema(), inner.input_schema(), "{name}");
        assert_eq!(wrapped.effect(), inner.effect(), "{name}");
        assert_eq!(wrapped.labels(), inner.labels(), "{name}");
        assert_eq!(wrapped.interruptible(), inner.interruptible(), "{name}");
        assert_eq!(wrapped.uses_workspace(), inner.uses_workspace(), "{name}");
        assert_eq!(wrapped.reversibility(), Reversibility::Residue, "{name}");
        assert!(wrapped.idempotent(), "{name}");
        assert!(wrapped.retriable(), "{name}");
        assert!(!wrapped.reconciles(), "{name}");
        assert_eq!(
            wrapped.key_placement(),
            Some(KeyPlacement::ClientAssignedName),
            "{name}"
        );
        assert!(wrapped.compensates(), "{name}");
        assert!(wrapped.captures(), "{name}");
        assert!(wrapped.discards_before_image(), "{name}");
        assert_eq!(wrapped.fence(), Fence::VersionCas, "{name}");
        assert!(wrapped.fence_case().is_some(), "{name}");
        let classified = wrapped.classify(json!({}), &ctx).await.unwrap();
        assert_eq!(
            classified,
            Classified::new(Reversibility::Clean, target()),
            "{name}"
        );
        wrapped.discard_before_image(&copy, &ctx).await.unwrap();
        // The sealed markers stay unforwarded: a wrapper is an app tool.
        assert!(wrapped.confinement().is_none(), "{name}");
        assert!(wrapped.builtin().is_none(), "{name}");
    }
}

#[test]
fn a_wrapper_keeps_the_class_and_the_findings_of_its_inner_tool() {
    let inner = Declares::shared();
    for (name, wrapped) in wrappings(&inner) {
        assert_eq!(
            declared_class(wrapped.as_ref()),
            declared_class(inner.as_ref()),
            "{name}"
        );
        assert_eq!(
            lint_tool(wrapped.as_ref()),
            lint_tool(inner.as_ref()),
            "{name}"
        );
    }
}

#[tokio::test]
async fn an_effect_call_through_a_wrapper_returns_the_inner_token() {
    let inner = Declares::shared();
    let ctx = ctx();
    let wrappings = wrappings(&inner);
    for (name, wrapped) in &wrappings {
        let executed = wrapped.execute_effect(json!({}), &ctx).await.unwrap();
        assert_eq!(executed.output, json!("effect"), "{name}");
        let token = executed.undo.expect("the inner token");
        assert_eq!(token.key(), ctx.effect_key(), "{name}");
        let status = wrapped.compensate(&token, &ctx).await.unwrap();
        assert_eq!(status, CompensationStatus::Restored, "{name}");
        let reconciled = wrapped.reconcile(json!({}), None, &ctx).await.unwrap();
        assert_eq!(
            reconciled,
            Reconciled::landed(json!("reconciled")),
            "{name}"
        );
    }
    let n = wrappings.len();
    assert_eq!(inner.effects.load(Ordering::SeqCst), n);
    assert_eq!(inner.compensations.load(Ordering::SeqCst), n);
    assert_eq!(inner.reconciles.load(Ordering::SeqCst), n);
    // No wrapper falls back to the plain `execute`.
    assert_eq!(inner.executes.load(Ordering::SeqCst), 0);
}

/// The owner asks for an undo, so it is no call of the run (issue #659).
#[cfg(feature = "self-debug")]
#[tokio::test]
async fn the_traces_record_an_effect_call_and_a_reconcile_but_no_undo() {
    let traces = Arc::new(crate::trace::Traces::default());
    let tool = crate::trace::Traced::wrap(Declares::shared(), &traces);
    let ctx = ctx();
    let executed = tool.execute_effect(json!({}), &ctx).await.unwrap();
    let token = executed.undo.expect("the inner token");
    tool.reconcile(json!({}), None, &ctx).await.unwrap();
    tool.compensate(&token, &ctx).await.unwrap();
    let trace = traces.take_unprompted().expect("the run of the calls");
    assert_eq!(trace.tools, vec!["declares"; 2]);
}

#[test]
fn the_wrapped_tools_of_a_default_build_give_the_findings_of_the_plain_ones() {
    let db = std::path::Path::new("/var/lg/lg.db");
    let plain = Tools::new(&ToolsConfig::default(), db, Some("k"), None);
    let findings = startup_lint(plain.all());
    let wrapped = Tools::new(&ToolsConfig::default(), db, Some("k"), None).spanned();
    assert_eq!(startup_lint(wrapped.all()), findings);
}
