//! The delivery of the assistant: the engine notice of each call that
//! waits, and the morning brief.
//!
//! The engine sends one notice before a gated call waits. The notice
//! holds the signal, the tool and the arguments. [`Notices`] keeps it as a
//! record in the stores. The daemon sets the requester and sends the
//! direct message after the drive, so the reviewer of `approve = "auto"`
//! decides first (ADR 0037).

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, ApprovalNotice, BoxFuture, Delivery, Report};
use littleguy_stores::{Notice, SqliteStores};

use crate::brief::BriefDelivery;

/// Keeps each approval notice, and sends the brief.
#[derive(Debug, Default)]
pub struct Notices {
    brief: Option<Arc<BriefDelivery>>,
    approvals: Option<Arc<SqliteStores>>,
}

impl Notices {
    /// A delivery that sends the brief with `brief`, and keeps each
    /// approval notice in `approvals`.
    #[must_use]
    pub const fn new(
        brief: Option<Arc<BriefDelivery>>,
        approvals: Option<Arc<SqliteStores>>,
    ) -> Self {
        Self { brief, approvals }
    }

    /// Whether it sends reports. Only the brief sends one.
    #[must_use]
    pub const fn delivers_reports(&self) -> bool {
        self.brief.is_some()
    }

    /// Whether it has no brief and no store. Then the engine default is
    /// enough.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.brief.is_none() && self.approvals.is_none()
    }

    /// Keeps `notice` in the stores.
    fn keep(&self, notice: &ApprovalNotice) -> Result<(), AgentError> {
        let call = &notice.call;
        let Some(stores) = &self.approvals else {
            // With no gate, no call waits. A notice here only gets a log line.
            tracing::info!(
                signal = %call.signal,
                tool = %call.tool,
                "a call waits, and no store keeps it"
            );
            return Ok(());
        };
        let id = stores.record_notice(&Notice {
            key: &notice.key(),
            execution: &call.execution_id.to_string(),
            signal: &call.signal,
            tool: &call.tool,
            arguments: &call.arguments,
            truncated: call.arguments_truncated,
            reason: &call.reason,
        })?;
        tracing::debug!(approval = id, tool = %call.tool, "a call waits");
        Ok(())
    }
}

impl Delivery for Notices {
    fn deliver<'a>(&'a self, report: &'a Report) -> BoxFuture<'a, Result<(), AgentError>> {
        match &self.brief {
            Some(brief) => brief.deliver(report),
            None => Box::pin(std::future::ready(Ok(()))),
        }
    }

    fn notify_approval<'a>(
        &'a self,
        notice: &'a ApprovalNotice,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(std::future::ready(self.keep(notice)))
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest::ExecutionId;
    use autumn_harvest::time::Timestamp;
    use autumn_harvest_agent::{AgentStop, ParkedCall, Report, ReportSource, RunId};
    use serde_json::json;

    use super::*;

    fn notice(run: &str, truncated: bool) -> ApprovalNotice {
        ParkedCall {
            run_id: RunId::new(run),
            execution_id: ExecutionId::new(),
            agent_id: None,
            session_id: None,
            signal: String::from("tool_approval:0:0:c1"),
            tool: String::from("run_code"),
            reason: String::from("the assistant wants to run code"),
            arguments: json!({"runtime": "sh", "code": "echo hi"}),
            arguments_truncated: truncated,
            timeout_secs: 60,
        }
        .notice(Timestamp::UNIX_EPOCH)
    }

    fn stores() -> Arc<SqliteStores> {
        Arc::new(SqliteStores::open_in_memory().unwrap())
    }

    #[tokio::test]
    async fn a_notice_becomes_one_record() {
        let stores = stores();
        let notices = Notices::new(None, Some(Arc::clone(&stores)));
        let sent = notice("1:s0", false);
        notices.notify_approval(&sent).await.unwrap();
        // The engine retries the activity, so the notice can come twice.
        notices.notify_approval(&sent).await.unwrap();
        let open = stores.open_approvals().unwrap();
        assert_eq!(open.len(), 1);
        let record = &open[0];
        assert_eq!(record.tool, "run_code");
        assert_eq!(record.arguments, sent.call.arguments);
        assert_eq!(record.reason, sent.call.reason);
        assert_eq!(record.signal.as_deref(), Some("tool_approval:0:0:c1"));
        let run = sent.call.execution_id.to_string();
        assert_eq!(record.execution.as_deref(), Some(run.as_str()));
        assert!(!record.truncated);
        assert_eq!(record.requester, None);
    }

    #[tokio::test]
    async fn a_cut_notice_stays_marked() {
        let stores = stores();
        let notices = Notices::new(None, Some(Arc::clone(&stores)));
        notices
            .notify_approval(&notice("1:s0", true))
            .await
            .unwrap();
        assert!(stores.open_approvals().unwrap()[0].truncated);
    }

    #[tokio::test]
    async fn with_no_store_and_no_brief_it_does_nothing() {
        let notices = Notices::default();
        assert!(notices.is_empty());
        assert!(!notices.delivers_reports());
        notices
            .notify_approval(&notice("1:s0", false))
            .await
            .unwrap();
        let report = Report {
            source: ReportSource::Heartbeat,
            run_id: RunId::new("1:s0"),
            segment: 0,
            session_id: None,
            text: String::from("hi"),
            stop: AgentStop::Completed,
        };
        notices.deliver(&report).await.unwrap();
    }
}
