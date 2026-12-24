//! The delivery of the assistant: the engine notice of each call that
//! waits, the morning brief, and the news of a heartbeat.
//!
//! The engine sends one notice before a gated call waits. The notice
//! holds the signal, the tool and the arguments. [`Notices`] keeps it as a
//! record in the stores. The daemon sets the requester and sends the
//! direct message after the drive, so the reviewer of `approve = "auto"`
//! decides first (ADR 0037).
//!
//! The engine sends each answer of an op too. [`target`] picks who gets
//! it: only a brief and a heartbeat reach a chat, each at its own user (ADR
//! `heartbeat-news-reaches-a-chat`). The channels send the answers to
//! people themselves.

use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentStop, ApprovalNotice, AuthorizationNotice, BoxFuture, Delivery, Report,
    ReportSource,
};
use littleguy_core::tick_target::{On, Target, target};
use littleguy_stores::{Notice, SqliteStores};

use crate::approvals;
use crate::brief::BriefDelivery;
#[cfg(feature = "heartbeat-chat")]
use crate::heartbeat_chat::HeartbeatChat;
use crate::wake::ArmedKind;

/// Keeps each approval notice, and sends the brief and the heartbeat news.
#[derive(Debug, Default)]
pub struct Notices {
    brief: Option<Arc<BriefDelivery>>,
    #[cfg(feature = "heartbeat-chat")]
    heartbeat: Option<Arc<HeartbeatChat>>,
    /// The kind of the armed wake, set by the wake plan.
    armed: Arc<ArmedKind>,
    approvals: Option<Arc<SqliteStores>>,
}

impl Notices {
    /// A delivery that sends the brief with `brief`, and keeps each
    /// approval notice in `approvals`.
    #[must_use]
    pub fn new(brief: Option<Arc<BriefDelivery>>, approvals: Option<Arc<SqliteStores>>) -> Self {
        Self {
            brief,
            approvals,
            ..Self::default()
        }
    }

    /// Reads the kind of each tick from `armed`, which the wake plan sets.
    #[must_use]
    pub fn armed_by(mut self, armed: Arc<ArmedKind>) -> Self {
        self.armed = armed;
        self
    }

    /// Sends the news of each heartbeat with `heartbeat`.
    #[cfg(feature = "heartbeat-chat")]
    #[must_use]
    pub fn with_heartbeat(mut self, heartbeat: Option<Arc<HeartbeatChat>>) -> Self {
        self.heartbeat = heartbeat;
        self
    }

    /// Whether the news of a heartbeat goes to a chat.
    #[cfg(feature = "heartbeat-chat")]
    const fn sends_heartbeats(&self) -> bool {
        self.heartbeat.is_some()
    }

    /// A build without the feature keeps the news in the web chat.
    #[cfg(not(feature = "heartbeat-chat"))]
    #[expect(clippy::unused_self, reason = "one signature for both builds")]
    const fn sends_heartbeats(&self) -> bool {
        false
    }

    /// Whether it sends reports. Only the brief and the heartbeat send one.
    #[must_use]
    pub const fn delivers_reports(&self) -> bool {
        self.brief.is_some() || self.sends_heartbeats()
    }

    /// Whether it sends no report and has no store. Then the engine default
    /// is enough.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !self.delivers_reports() && self.approvals.is_none()
    }

    /// Sends `report` to the user of its kind of tick, if any.
    async fn send(&self, report: &Report) -> Result<(), AgentError> {
        let answered = matches!(report.stop, AgentStop::Completed | AgentStop::OutputCapped);
        let target = target(
            report.source == ReportSource::Heartbeat,
            self.armed.get(),
            answered,
            On {
                brief: self.brief.is_some(),
                heartbeat: self.sends_heartbeats(),
            },
        );
        match target {
            Target::Brief => {
                if let Some(brief) = &self.brief {
                    return brief.send(report).await;
                }
            }
            Target::Heartbeat =>
            {
                #[cfg(feature = "heartbeat-chat")]
                if let Some(heartbeat) = &self.heartbeat {
                    return heartbeat.send(report).await;
                }
            }
            Target::Nobody => {}
        }
        Ok(())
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

    /// Keeps `notice` when an undo waits for a connect (ADR
    /// `the-owner-undoes-a-step`). The history of the run names no such
    /// wait, so only this notice says which account the undo needs. The
    /// daemon records the connect wait of a call itself, from the history.
    fn keep_connect(&self, notice: &AuthorizationNotice) -> Result<(), AgentError> {
        let wait = &notice.wait;
        // The end user, the link and the reason can be private.
        tracing::info!(signal = %wait.signal, tool = %wait.tool, "a call waits for a connect");
        let Some(stores) = self
            .approvals
            .as_ref()
            .filter(|_| approvals::is_undo_connect(&wait.signal))
        else {
            return Ok(());
        };
        let run = wait.execution_id.to_string();
        stores.record_notice(&Notice {
            key: &approvals::connect_key(&run, &wait.signal),
            execution: &run,
            signal: &wait.signal,
            tool: &wait.tool,
            arguments: &approvals::connect_arguments(&wait.request.integration),
            truncated: false,
            reason: wait
                .request
                .reason
                .as_deref()
                .unwrap_or(approvals::CONNECT_REASON),
        })?;
        Ok(())
    }
}

impl Delivery for Notices {
    fn deliver<'a>(&'a self, report: &'a Report) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(self.send(report))
    }

    fn notify_approval<'a>(
        &'a self,
        notice: &'a ApprovalNotice,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(std::future::ready(self.keep(notice)))
    }

    fn notify_authorization<'a>(
        &'a self,
        notice: &'a AuthorizationNotice,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(std::future::ready(self.keep_connect(notice)))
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

    /// An undo that waits for a connect is a request. The connect of a call
    /// is not, because the daemon records that one from the history.
    #[tokio::test]
    async fn an_undo_that_needs_a_connect_becomes_one_record() {
        let stores = stores();
        let notices = Notices::new(None, Some(Arc::clone(&stores)));
        let sent = |signal: &str| -> AuthorizationNotice {
            serde_json::from_value(json!({
                "run_id": "1:s0",
                "execution_id": ExecutionId::new(),
                "signal": signal,
                "tool": "send",
                "request": {"integration": "google"},
                "timeout_secs": 60,
                "deadline": "2026-12-24T00:00:00Z",
            }))
            .unwrap()
        };
        let call = sent("tool_authorization:0:0:c1");
        notices.notify_authorization(&call).await.unwrap();
        assert_eq!(stores.open_approvals().unwrap(), Vec::new());
        let undo = sent("undo_authorization:0:0:c1");
        notices.notify_authorization(&undo).await.unwrap();
        notices.notify_authorization(&undo).await.unwrap();
        let open = stores.open_approvals().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].tool, "send");
        assert_eq!(open[0].signal.as_deref(), Some("undo_authorization:0:0:c1"));
        assert_eq!(open[0].reason, approvals::CONNECT_REASON);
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

    /// A delivery with a brief and a heartbeat for two users of `fake`, with
    /// the kind that the wake plan would set.
    #[cfg(all(feature = "heartbeat-chat", feature = "discord"))]
    fn two_users(fake: &littleguy_channels::testing::FakeDiscord) -> (Notices, Arc<ArmedKind>) {
        let config = littleguy_core::Config::parse(
            "owner = \"mark\"\n[brief]\nto = \"discord:1\"\n[heartbeat]\ndeliver = \"discord:2\"",
        )
        .unwrap();
        let stores = stores();
        let chats = Arc::new(crate::chats::Chats::default());
        chats.set_discord(littleguy_channels::DiscordRest::new(
            fake.api_base.clone(),
            "token",
        ));
        let brief = BriefDelivery::new(
            config.brief.as_ref().unwrap(),
            Arc::clone(&stores),
            Arc::clone(&chats),
        );
        let armed = Arc::<ArmedKind>::default();
        let notices = Notices::new(Some(Arc::new(brief)), None)
            .armed_by(Arc::clone(&armed))
            .with_heartbeat(HeartbeatChat::of(&config, Some(&stores), &chats));
        (notices, armed)
    }

    #[cfg(all(feature = "heartbeat-chat", feature = "discord"))]
    #[tokio::test]
    async fn each_tick_writes_to_its_own_user_once_and_an_early_stop_is_no_news() {
        use littleguy_core::tick_target::TickKind;

        let fake = littleguy_channels::testing::FakeDiscord::start()
            .await
            .unwrap();
        let (notices, armed) = two_users(&fake);
        assert!(notices.delivers_reports());
        let report = |run: &str, source, stop| Report {
            source,
            run_id: RunId::new(run),
            segment: 0,
            session_id: None,
            text: format!("text of {run}"),
            stop,
        };
        let tick = ReportSource::Heartbeat;
        let done = AgentStop::Completed;
        for (kind, report) in [
            // A reflection and a booked wake stay in the web chat.
            (TickKind::Other, report("other", tick, done)),
            (TickKind::Heartbeat, report("beat", tick, done)),
            // The engine delivers at least once.
            (TickKind::Heartbeat, report("beat", tick, done)),
            // With the provider down, each tick fails.
            (TickKind::Heartbeat, report("down", tick, AgentStop::Failed)),
            // The answer to a person, while a heartbeat is armed.
            (
                TickKind::Heartbeat,
                report("person", ReportSource::Run, done),
            ),
            (TickKind::Brief, report("brief", tick, done)),
            (
                TickKind::Brief,
                report("cut", tick, AgentStop::StepsExhausted),
            ),
        ] {
            armed.set(kind);
            notices.deliver(&report).await.unwrap();
        }
        let sent: Vec<(String, String)> = fake
            .sent()
            .into_iter()
            .map(|sent| (sent.channel_id, sent.content))
            .collect();
        let dm = |channel: &str, text: &str| (String::from(channel), String::from(text));
        assert_eq!(
            sent,
            [
                dm("dm2", "text of beat"),
                dm("dm1", "text of brief"),
                dm("dm1", "text of cut"),
            ]
        );
    }
}
